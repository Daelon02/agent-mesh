pub(crate) mod api;
mod drafts;
pub(crate) mod knowledge;
pub(crate) mod plugins;

use async_trait::async_trait;
use core_domain::{
    would_create_cycle_from_pairs, AgentConfig, AgentEdge, AgentId, AppError, AppResult,
    AttachmentPreview, AuthChannel, AuthMode, ChatChange, ChatGroup, ChatId, ChatMessage,
    ChatPreferences, ChatThread, EdgeId, MessageId, MessageOrigin, ModelDescriptor, ModelId,
    NodeId, NodeTarget, ProviderKind, RemoteNodeConfig, Workspace, WorkspaceId,
};
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteQueryResult},
    SqlitePool,
};
use url::Url;

use crate::{
    codec::{self, encode, scope, tag},
    MeshRepository,
};

#[derive(Clone)]
pub struct SqliteRepository {
    pool: SqlitePool,
}

fn db(error: sqlx::Error) -> AppError {
    match error {
        sqlx::Error::RowNotFound => AppError::NotFound("database record".into()),
        sqlx::Error::Database(e) if e.message() == "invalid edge scope" => {
            AppError::Graph(e.message().into())
        }
        other => AppError::Storage(other.to_string()),
    }
}

fn changed(result: sqlx::Result<SqliteQueryResult>, entity: &str) -> AppResult<()> {
    if result.map_err(db)?.rows_affected() == 0 {
        return Err(AppError::NotFound(entity.into()));
    }
    Ok(())
}

fn credential_free_url(raw: &str) -> AppResult<Url> {
    let url = Url::parse(raw).map_err(|_| AppError::Storage("invalid endpoint URL".into()))?;
    if !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.contains(char::is_control)
    {
        return Err(AppError::Storage(
            "expected an endpoint without credentials, query or fragment".into(),
        ));
    }
    Ok(url)
}

fn validate_node(node: &RemoteNodeConfig) -> AppResult<()> {
    if !matches!(credential_free_url(&node.ws_url)?.scheme(), "ws" | "wss") {
        return Err(AppError::Storage("expected a WebSocket URL".into()));
    }
    Ok(())
}

fn validate_agent(value: &AgentConfig) -> AppResult<()> {
    if let Some(gate) = &value.verification_gate {
        gate.validate()?;
    }
    if let AuthMode::ApiKey { secret_key_name } = &value.auth_mode {
        if core_domain::looks_secret(secret_key_name)
            || secret_key_name.starts_with("sk-")
            || secret_key_name.contains(char::is_control)
        {
            return Err(AppError::Validation("Invalid API key reference".into()));
        }
    }
    if let AuthMode::LocalDesktop {
        endpoint: Some(raw),
        ..
    } = &value.auth_mode
    {
        credential_free_url(raw)?;
    }
    validate_position(value.canvas_x, value.canvas_y)
}

fn validate_position(x: f32, y: f32) -> AppResult<()> {
    if !x.is_finite() || !y.is_finite() {
        return Err(AppError::Storage("non-finite canvas position".into()));
    }
    Ok(())
}

impl SqliteRepository {
    pub async fn connect_and_migrate(database_url: &str) -> AppResult<Self> {
        let options = database_url
            .parse::<SqliteConnectOptions>()
            .map_err(db)?
            .create_if_missing(true)
            .foreign_keys(true);
        let (path, params) = database_url.split_once('?').unwrap_or((database_url, ""));
        let memory = matches!(path, "sqlite::memory:" | "sqlite://:memory:" | ":memory:")
            || url::form_urlencoded::parse(params.as_bytes())
                .any(|(k, v)| k == "mode" && v == "memory");
        let pool = if memory {
            // The last connection owns the in-memory database. Never retire it on a timer.
            SqlitePoolOptions::new()
                .max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
                .connect_with(options)
                .await
        } else {
            SqlitePoolOptions::new()
                .connect_with(options.journal_mode(SqliteJournalMode::Wal))
                .await
        }
        .map_err(db)?;
        let mut migrations = sqlx::migrate!("../../migrations");
        // A preview build shipped the unchanged API usage script as v15.
        // Keep SQLx checksum validation and history intact on that branch.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='_sqlx_migrations')",
        )
        .fetch_one(&pool)
        .await
        .map_err(db)?
        {
            let prior: Option<Vec<u8>> =
                sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=15")
                    .fetch_optional(&pool)
                    .await
                    .map_err(db)?;
            if migrations
                .iter()
                .any(|m| m.version == 16 && prior.as_deref() == Some(m.checksum.as_ref()))
            {
                let scripts = migrations.migrations.to_mut();
                for script in scripts.iter_mut() {
                    script.version = match script.version {
                        15 => 16,
                        16 => 15,
                        v => v,
                    };
                }
                scripts.sort_by_key(|m| m.version);
            }
        }
        migrations
            .run(&pool)
            .await
            .map_err(|e| AppError::Storage(e.to_string()))?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    // Take the write lock before reading the graph. Concurrent writers cannot
    // both observe an acyclic snapshot and then jointly introduce a cycle.
    async fn write_edge(&self, edge: &AgentEdge, operation: EdgeWrite) -> AppResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let replaced_id = match operation {
            EdgeWrite::Create => None,
            EdgeWrite::Update => Some(edge.id.to_string()),
        };
        let links = sqlx::query(
            "SELECT source_agent_id, target_agent_id FROM agent_edges WHERE id IS NOT ?",
        )
        .bind(replaced_id)
        .try_map(codec::endpoints)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        if would_create_cycle_from_pairs(links, edge.source_agent_id, edge.target_agent_id) {
            return Err(AppError::Graph("edge would create a cycle".into()));
        }
        let query = match operation {
            EdgeWrite::Create => sqlx::query(
                "INSERT INTO agent_edges (id, workspace_id, source_agent_id, target_agent_id,
                  edge_mode_json, transform_template, handoff_format, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
            EdgeWrite::Update => sqlx::query(
                "UPDATE agent_edges SET workspace_id = ?2, source_agent_id = ?3, target_agent_id = ?4,
                  edge_mode_json = ?5, transform_template = ?6, handoff_format = ?7 WHERE id = ?1"),
        };
        let query = query
            .bind(edge.id.to_string())
            .bind(edge.workspace_id.map(|id| id.to_string()))
            .bind(edge.source_agent_id.to_string())
            .bind(edge.target_agent_id.to_string())
            .bind(encode(&edge.mode)?)
            .bind(&edge.transform_template)
            .bind(tag(edge.handoff_format)?);
        let query = match operation {
            EdgeWrite::Create => query.bind(edge.created_at),
            EdgeWrite::Update => query,
        };
        changed(query.execute(&mut *tx).await, "edge")?;
        tx.commit().await.map_err(db)
    }
}

enum EdgeWrite {
    Create,
    Update,
}

#[async_trait]
impl MeshRepository for SqliteRepository {
    async fn list_project_memory(
        &self,
        workspace: WorkspaceId,
    ) -> AppResult<Vec<core_domain::ProjectMemoryEntry>> {
        use sqlx::Row;
        sqlx::query("SELECT * FROM project_memory WHERE workspace_id=? ORDER BY created_at,id")
            .bind(workspace.to_string())
            .try_map(|r| {
                Ok(core_domain::ProjectMemoryEntry {
                    id: core_domain::ProjectMemoryId(codec::id(&r, "id")?),
                    workspace_id: workspace,
                    kind: codec::variant(&r, "kind")?,
                    title: r.try_get("title")?,
                    content: r.try_get("content")?,
                    source_message_id: r
                        .try_get::<Option<&str>, _>("source_message_id")?
                        .map(uuid::Uuid::try_parse)
                        .transpose()
                        .map_err(|e| sqlx::Error::Decode(e.into()))?
                        .map(MessageId),
                    created_at: r.try_get("created_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }
    async fn save_project_memory(&self, e: &core_domain::ProjectMemoryEntry) -> AppResult<()> {
        e.validate()?;
        changed(sqlx::query("INSERT INTO project_memory(id,workspace_id,kind,title,content,source_message_id,created_at,updated_at)
            SELECT ?1,?2,?3,?4,?5,?6,?7,?8 WHERE ?6 IS NULL OR EXISTS(
              SELECT 1 FROM messages m JOIN chats c ON c.id=m.chat_id JOIN agents a ON a.id=c.agent_id
              WHERE m.id=?6 AND a.workspace_id=?2)
            ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,title=excluded.title,content=excluded.content,
            source_message_id=excluded.source_message_id,updated_at=excluded.updated_at
            WHERE project_memory.workspace_id=excluded.workspace_id")
            .bind(e.id.to_string()).bind(e.workspace_id.to_string()).bind(tag(e.kind)?)
            .bind(e.title.trim()).bind(e.content.trim()).bind(e.source_message_id.map(|id|id.to_string()))
            .bind(e.created_at).bind(e.updated_at).execute(&self.pool).await,"project memory or source")
    }
    async fn delete_project_memory(
        &self,
        id: core_domain::ProjectMemoryId,
    ) -> AppResult<WorkspaceId> {
        sqlx::query("DELETE FROM project_memory WHERE id=? RETURNING workspace_id")
            .bind(id.to_string())
            .try_map(|r| codec::id(&r, "workspace_id").map(WorkspaceId))
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn load_chat_summary(&self, chat: ChatId) -> AppResult<Option<core_domain::ChatSummary>> {
        use sqlx::Row;
        let summary=sqlx::query("SELECT through_message_id,summary_text,token_estimate,updated_at FROM chat_summaries WHERE chat_id=?")
            .bind(chat.to_string()).try_map(|r|Ok(core_domain::ChatSummary{
                chat_id:chat,through_message_id:MessageId(codec::id(&r,"through_message_id")?),
                summary_text:r.try_get("summary_text")?,token_estimate:r.try_get("token_estimate")?,updated_at:r.try_get("updated_at")?
            })).fetch_optional(&self.pool).await.map_err(db)?;
        if let Some(s) = &summary {
            s.validate()?;
        }
        Ok(summary)
    }

    async fn save_chat_summary(&self, s: &core_domain::ChatSummary) -> AppResult<()> {
        s.validate()?;
        changed(sqlx::query("INSERT INTO chat_summaries(chat_id,through_message_id,summary_text,token_estimate,updated_at)
          SELECT chat_id,id,?,?,? FROM messages WHERE chat_id=? AND id=?
          ON CONFLICT(chat_id) DO UPDATE SET through_message_id=excluded.through_message_id,
          summary_text=excluded.summary_text,token_estimate=excluded.token_estimate,updated_at=excluded.updated_at")
          .bind(&s.summary_text).bind(s.token_estimate).bind(s.updated_at).bind(s.chat_id.to_string()).bind(s.through_message_id.to_string())
          .execute(&self.pool).await,"summary boundary")
    }
    async fn clear_chat_summary(&self, chat: ChatId) -> AppResult<()> {
        sqlx::query("DELETE FROM chat_summaries WHERE chat_id=?")
            .bind(chat.to_string())
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }
    async fn save_tool_artifact(
        &self,
        a: &core_domain::ToolArtifact,
        output: &str,
    ) -> AppResult<()> {
        sqlx::query(
            "INSERT INTO tool_artifacts(call_id,chat_id,run_id,label,output) VALUES(?,?,?,?,?)",
        )
        .bind(a.call_id.to_string())
        .bind(a.chat_id.to_string())
        .bind(a.run_id.to_string())
        .bind(&a.label)
        .bind(output)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }
    async fn tool_artifacts(&self, chat: ChatId) -> AppResult<Vec<core_domain::ToolArtifact>> {
        use sqlx::Row;
        sqlx::query(
            "SELECT run_id,call_id,label FROM tool_artifacts WHERE chat_id=? ORDER BY call_id DESC",
        )
        .bind(chat.to_string())
        .try_map(|r| {
            Ok(core_domain::ToolArtifact {
                chat_id: chat,
                run_id: core_domain::RunId(codec::id(&r, "run_id")?),
                call_id: core_domain::ToolCallId(codec::id(&r, "call_id")?),
                label: r.try_get("label")?,
            })
        })
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }
    async fn tool_output(&self, chat: ChatId, id: core_domain::ToolCallId) -> AppResult<String> {
        sqlx::query_scalar("SELECT output FROM tool_artifacts WHERE chat_id=? AND call_id=?")
            .bind(chat.to_string())
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    async fn load_settings(&self) -> AppResult<core_domain::AppSettings> {
        let json: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM app_settings WHERE key = ?")
                .bind("app")
                .fetch_optional(&self.pool)
                .await
                .map_err(db)?;
        let Some(json) = json else {
            return Ok(Default::default());
        };
        let settings: core_domain::AppSettings = serde_json::from_str(&json)
            .map_err(|_| AppError::Storage("Invalid application settings".into()))?;
        settings.validate()?;
        Ok(settings)
    }

    async fn save_settings(&self, settings: &core_domain::AppSettings) -> AppResult<()> {
        settings.validate()?;
        sqlx::query("INSERT INTO app_settings(key, value_json, updated_at) VALUES (?, ?, ?)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at")
            .bind("app").bind(encode(settings)?)
            .bind((time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64)
            .execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    async fn message_links(&self, chat: ChatId) -> AppResult<Vec<crate::MessageLink>> {
        // Both branches start from the selected chat instead of scanning all deliveries.
        sqlx::query("WITH pairs AS (
            SELECT s.id AS src, s.chat_id AS src_chat, d.id AS dst, d.chat_id AS dst_chat, d.source_edge_id AS edge
            FROM messages s JOIN messages d ON d.source_message_id = s.id WHERE s.chat_id = ?1
            UNION ALL
            SELECT s.id, s.chat_id, d.id, d.chat_id, d.source_edge_id
            FROM messages d JOIN messages s ON s.id = d.source_message_id WHERE d.chat_id = ?1
            UNION ALL
            SELECT s.id, s.chat_id, d.id, d.chat_id, f.source_edge_id
            FROM messages s JOIN fan_in_sources f ON s.id=f.source_message_id
            JOIN messages d ON d.id=f.destination_id WHERE s.chat_id=?1
            UNION ALL
            SELECT s.id, s.chat_id, d.id, d.chat_id, f.source_edge_id
            FROM messages d JOIN fan_in_sources f ON d.id=f.destination_id
            JOIN messages s ON s.id=f.source_message_id WHERE d.chat_id=?1
        )
        SELECT p.*, a.agent_id AS src_agent, b.agent_id AS dst_agent FROM pairs p
        JOIN chats a ON a.id = p.src_chat JOIN chats b ON b.id = p.dst_chat ORDER BY p.dst")
            .bind(chat.to_string()).try_map(codec::link).fetch_all(&self.pool).await.map_err(db)
    }

    async fn delivery_exists(
        &self,
        source_message_id: MessageId,
        source_edge_id: EdgeId,
    ) -> AppResult<bool> {
        let origin = MessageOrigin::Forwarded {
            source_message_id,
            source_edge_id,
        };
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM messages WHERE delivery_key = ?
        UNION ALL SELECT 1 FROM fan_in_sources WHERE source_message_id=? AND source_edge_id=?)",
        )
        .bind(origin.delivery_key())
        .bind(source_message_id.to_string())
        .bind(source_edge_id.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }

    async fn list_incoming_edges(&self, target: AgentId) -> AppResult<Vec<AgentEdge>> {
        sqlx::query("SELECT * FROM agent_edges WHERE target_agent_id=? ORDER BY created_at,id")
            .bind(target.to_string())
            .try_map(codec::edge)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }
    async fn list_outgoing_edges(&self, agent: AgentId) -> AppResult<Vec<AgentEdge>> {
        sqlx::query("SELECT * FROM agent_edges WHERE source_agent_id = ? ORDER BY created_at, id")
            .bind(agent.to_string())
            .try_map(codec::edge)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_all_agents(&self) -> AppResult<Vec<AgentConfig>> {
        sqlx::query("SELECT * FROM agents ORDER BY created_at, id")
            .try_map(codec::agent)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_all_edges(&self) -> AppResult<Vec<AgentEdge>> {
        sqlx::query("SELECT * FROM agent_edges ORDER BY created_at, id")
            .try_map(codec::edge)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn create_workspace(&self, value: &Workspace) -> AppResult<()> {
        sqlx::query("INSERT INTO workspaces (id, name, created_at) VALUES (?, ?, ?)")
            .bind(value.id.to_string())
            .bind(&value.name)
            .bind(value.created_at)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    async fn update_workspace(&self, value: &Workspace) -> AppResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let id = value.id.to_string();
        let previous: String = sqlx::query_scalar("SELECT name FROM workspaces WHERE id=?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        // Materialize existing name-based matches so a rename keeps the project together.
        // SQLite lower() handles only ASCII, so fold these names just as the sidebar does.
        let previous = previous.to_lowercase();
        if previous != value.name.to_lowercase() {
            let names: Vec<String> = sqlx::query_scalar(
                "SELECT DISTINCT COALESCE(folder,folder_hint) FROM chats
                 WHERE group_workspace_id IS NULL AND COALESCE(folder,folder_hint) IS NOT NULL",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
            let matched: Vec<_> = names
                .into_iter()
                .filter(|s| s.to_lowercase() == previous)
                .collect();
            if !matched.is_empty() {
                sqlx::query(
                    "UPDATE chats SET group_workspace_id=?,folder=NULL
                    WHERE group_workspace_id IS NULL AND COALESCE(folder,folder_hint)
                    IN (SELECT value FROM json_each(?))",
                )
                .bind(&id)
                .bind(encode(&matched)?)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
        }
        changed(
            sqlx::query("UPDATE workspaces SET name = ? WHERE id = ?")
                .bind(&value.name)
                .bind(id)
                .execute(&mut *tx)
                .await,
            "workspace",
        )?;
        tx.commit().await.map_err(db)
    }

    async fn sidebar_projects(&self) -> AppResult<Vec<core_domain::SidebarProject>> {
        sqlx::query(
            "SELECT workspace_id,folder_key,folder_label,position,pinned FROM sidebar_projects",
        )
        .try_map(codec::sidebar_project)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    async fn save_project_order(&self, order: &[(ChatGroup, bool)]) -> AppResult<()> {
        let rows = order
            .iter()
            .map(|(group, pinned)| match group {
                ChatGroup::Project(id) => Ok((Some(id.to_string()), None, *pinned)),
                ChatGroup::Folder(key) => Ok((None, Some(key), *pinned)),
                _ => Err(AppError::Validation(
                    "Only projects and folders can be reordered".into(),
                )),
            })
            .collect::<AppResult<Vec<_>>>()?;
        // One atomic write regardless of the number of projects. Leave folder labels untouched.
        sqlx::query("INSERT INTO sidebar_projects(workspace_id,folder_key,pinned,position)
            SELECT json_extract(value,'$[0]'),json_extract(value,'$[1]'),json_extract(value,'$[2]'),key
            FROM json_each(?) WHERE true
            ON CONFLICT DO UPDATE SET position=excluded.position, pinned=excluded.pinned")
            .bind(encode(&rows)?).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }

    async fn rename_sidebar_folder(&self, key: &str, label: &str) -> AppResult<()> {
        sqlx::query(
            "INSERT INTO sidebar_projects(folder_key,folder_label) VALUES(?,?)
            ON CONFLICT(folder_key) DO UPDATE SET folder_label=excluded.folder_label",
        )
        .bind(key)
        .bind(label)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn create_remote_node(&self, value: &RemoteNodeConfig) -> AppResult<()> {
        validate_node(value)?;
        sqlx::query(
            "INSERT INTO remote_nodes (id, name, ws_url, token_secret_key, platform, created_at)
                      VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(value.id.to_string())
        .bind(&value.name)
        .bind(&value.ws_url)
        .bind(&value.token_secret_key)
        .bind(tag(value.platform)?)
        .bind(value.created_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn update_remote_node(&self, value: &RemoteNodeConfig) -> AppResult<()> {
        validate_node(value)?;
        changed(
            sqlx::query(
                "UPDATE remote_nodes SET name = ?, ws_url = ?,
            token_secret_key = ?, platform = ? WHERE id = ?",
            )
            .bind(&value.name)
            .bind(&value.ws_url)
            .bind(&value.token_secret_key)
            .bind(tag(value.platform)?)
            .bind(value.id.to_string())
            .execute(&self.pool)
            .await,
            "remote node",
        )
    }

    async fn create_agent(&self, value: &AgentConfig) -> AppResult<()> {
        validate_agent(value)?;
        sqlx::query(
            "INSERT INTO agents (id, workspace_id, name, provider_kind, auth_mode_json,
            node_target_json, selected_model, system_prompt, canvas_x, canvas_y, created_at, fan_in_policy, verification_gate)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(value.id.to_string())
        .bind(value.workspace_id.to_string())
        .bind(&value.name)
        .bind(tag(value.provider_kind)?)
        .bind(encode(&value.auth_mode)?)
        .bind(encode(&value.node_target)?)
        .bind(value.selected_model.as_ref().map(|id| id.0.as_str()))
        .bind(&value.system_prompt)
        .bind(value.canvas_x)
        .bind(value.canvas_y)
        .bind(value.created_at).bind(tag(value.fan_in_policy)?).bind(value.verification_gate.as_ref().map(encode).transpose()?)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn update_agent(&self, value: &AgentConfig) -> AppResult<()> {
        validate_agent(value)?;
        changed(
            sqlx::query(
                "UPDATE agents SET name = ?, provider_kind = ?, auth_mode_json = ?,
             node_target_json = ?, selected_model = ?, system_prompt = ?, canvas_x = ?, canvas_y = ?, fan_in_policy = ?, verification_gate = ?
             WHERE id = ? AND workspace_id = ?",
            )
            .bind(&value.name)
            .bind(tag(value.provider_kind)?)
            .bind(encode(&value.auth_mode)?)
            .bind(encode(&value.node_target)?)
            .bind(value.selected_model.as_ref().map(|id| id.0.as_str()))
            .bind(&value.system_prompt)
            .bind(value.canvas_x)
            .bind(value.canvas_y).bind(tag(value.fan_in_policy)?).bind(value.verification_gate.as_ref().map(encode).transpose()?)
            .bind(value.id.to_string())
            .bind(value.workspace_id.to_string())
            .execute(&self.pool)
            .await,
            "agent",
        )
    }

    async fn update_agent_position(&self, id: AgentId, x: f32, y: f32) -> AppResult<()> {
        validate_position(x, y)?;
        changed(
            sqlx::query("UPDATE agents SET canvas_x = ?, canvas_y = ? WHERE id = ?")
                .bind(x)
                .bind(y)
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "agent",
        )
    }

    async fn imported_message_count(&self, chat: ChatId) -> AppResult<usize> {
        let count: Option<i64> = sqlx::query_scalar(
            "SELECT COALESCE(i.message_count,c.fork_message_count)
                FROM chats c LEFT JOIN chat_imports i ON i.chat_id=c.id WHERE c.id=?",
        )
        .bind(chat.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        usize::try_from(count.unwrap_or_default())
            .map_err(|_| AppError::Storage("Invalid import size".into()))
    }

    async fn import_chats(
        &self,
        agent: AgentId,
        chats: &[&crate::history::Conversation],
        now: i64,
    ) -> AppResult<crate::history::ImportResult> {
        use uuid::Uuid;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let mut opened = None;
        let mut created = Vec::new();
        for chat in chats {
            let key = chat.agent_key(agent);
            let previous: Option<String> =
                sqlx::query_scalar("SELECT chat_id FROM chat_imports WHERE source_key = ?")
                    .bind(key.as_slice())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            if let Some(id) = previous {
                // Enrich older imports without overwriting manual grouping or duplicating messages.
                if let Some(hint) = &chat.folder_hint {
                    sqlx::query(
                        "UPDATE chats SET folder_hint=? WHERE id=? AND folder_hint IS NULL",
                    )
                    .bind(hint)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                }
                opened.get_or_insert(ChatId(
                    Uuid::try_parse(&id)
                        .map_err(|_| AppError::Storage("Invalid chat ID".into()))?,
                ));
                continue;
            }
            let id = ChatId(Uuid::now_v7());
            let chat_id = id.to_string();
            let start = chat
                .entries
                .first()
                .and_then(|m| m.timestamp)
                .unwrap_or(now)
                .min(now);
            sqlx::query(
                "INSERT INTO chats (id,agent_id,title,created_at,folder_hint) VALUES(?,?,?,?,?)",
            )
            .bind(&chat_id)
            .bind(agent.to_string())
            .bind(&chat.title)
            .bind(start)
            .bind(&chat.folder_hint)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query(
                "INSERT INTO chat_imports (chat_id,source_key,message_count) VALUES (?,?,?)",
            )
            .bind(&chat_id)
            .bind(key.as_slice())
            .bind(chat.entries.len() as i64)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            let mut at = start;
            for entry in &chat.entries {
                // Preserve branch order despite missing, skewed or equal export times.
                at = entry.timestamp.unwrap_or(at).clamp(at, now);
                sqlx::query(
                    "INSERT INTO messages (id,chat_id,role,content,created_at) VALUES(?,?,?,?,?)",
                )
                .bind(Uuid::now_v7().to_string())
                .bind(&chat_id)
                .bind(tag(entry.role)?)
                .bind(&entry.text)
                .bind(at)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            opened.get_or_insert(id);
            created.push(id);
        }
        let opened =
            opened.ok_or_else(|| AppError::Validation("Select at least one chat.".into()))?;
        tx.commit().await.map_err(db)?;
        Ok(crate::history::ImportResult {
            opened,
            existing: chats.len() - created.len(),
            created,
        })
    }

    async fn latest_assistant(&self, chat: ChatId) -> AppResult<Option<ChatMessage>> {
        sqlx::query("SELECT * FROM messages WHERE chat_id=? AND role='Assistant' ORDER BY created_at DESC,id DESC LIMIT 1")
            .bind(chat.to_string()).try_map(codec::message).fetch_optional(&self.pool).await.map_err(db)
    }

    async fn fork_chat(
        &self,
        source: ChatId,
        through: MessageId,
        branch: &ChatThread,
    ) -> AppResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let src = source.to_string();
        let id = branch.id.to_string();
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT m.id FROM messages m JOIN messages cut ON cut.chat_id=m.chat_id
             WHERE m.chat_id=? AND cut.id=? AND (m.created_at,m.id)<=(cut.created_at,cut.id)
             ORDER BY m.created_at,m.id",
        )
        .bind(&src)
        .bind(through.to_string())
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        if ids.is_empty() {
            return Err(AppError::NotFound("fork point in this chat".into()));
        }
        changed(sqlx::query(
            "INSERT INTO chats (id,agent_id,title,created_at,chat_model,group_workspace_id,folder,folder_hint,fork_message_count)
             SELECT ?,agent_id,?,?,chat_model,group_workspace_id,folder,folder_hint,?
             FROM chats WHERE id=? AND agent_id=?")
            .bind(&id).bind(&branch.title).bind(branch.created_at).bind(ids.len() as i64)
            .bind(&src).bind(branch.agent_id.to_string()).execute(&mut *tx).await,"source chat")?;
        // The default-model trigger may have replaced an explicitly unset model.
        sqlx::query(
            "UPDATE chats SET chat_model=(SELECT chat_model FROM chats WHERE id=?) WHERE id=?",
        )
        .bind(&src)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let boundary: Option<String> =
            sqlx::query_scalar("SELECT through_message_id FROM chat_summaries WHERE chat_id=?")
                .bind(&src)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        for old in ids {
            let new = uuid::Uuid::now_v7().to_string();
            // A snapshot is not a second delivery. Keep the original delivery key on its owner.
            sqlx::query(
                "INSERT INTO messages (id,chat_id,role,content,model_used,created_at)
                SELECT ?,?,role,content,model_used,created_at FROM messages WHERE id=?",
            )
            .bind(&new)
            .bind(&id)
            .bind(&old)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if boundary.as_ref() == Some(&old) {
                sqlx::query("INSERT INTO chat_summaries(chat_id,through_message_id,summary_text,token_estimate,updated_at)
                SELECT ?,?,summary_text,token_estimate,updated_at FROM chat_summaries WHERE chat_id=?")
                .bind(&id).bind(&new).bind(&src).execute(&mut *tx).await.map_err(db)?;
            }
            sqlx::query(
                "INSERT INTO message_attachments (message_id,ordinal,name,size,thumbnail)
                SELECT ?,ordinal,name,size,thumbnail FROM message_attachments WHERE message_id=?",
            )
            .bind(&new)
            .bind(&old)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            sqlx::query("INSERT INTO attachment_files (message_id,ordinal,extracted_text,original_bytes)
                SELECT ?,ordinal,extracted_text,original_bytes FROM attachment_files WHERE message_id=?")
                .bind(&new).bind(&old).execute(&mut *tx).await.map_err(db)?;
            sqlx::query(
                "INSERT INTO attachment_images (message_id,ordinal,image_bytes)
                SELECT ?,ordinal,image_bytes FROM attachment_images WHERE message_id=?",
            )
            .bind(&new)
            .bind(&old)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    async fn create_chat(&self, value: &ChatThread) -> AppResult<()> {
        sqlx::query(
            "INSERT INTO chats (id, agent_id, title, external_thread_id, created_at)
            VALUES (?, ?, ?, ?, ?)",
        )
        .bind(value.id.to_string())
        .bind(value.agent_id.to_string())
        .bind(&value.title)
        .bind(&value.external_thread_id)
        .bind(value.created_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn update_chat(&self, value: &ChatThread) -> AppResult<()> {
        changed(
            sqlx::query(
                "UPDATE chats SET title = ?, external_thread_id = ? WHERE id = ? AND agent_id = ?",
            )
            .bind(&value.title)
            .bind(&value.external_thread_id)
            .bind(value.id.to_string())
            .bind(value.agent_id.to_string())
            .execute(&self.pool)
            .await,
            "chat",
        )
    }

    async fn create_edge(&self, value: &AgentEdge) -> AppResult<()> {
        self.write_edge(value, EdgeWrite::Create).await
    }

    async fn update_edge(&self, value: &AgentEdge) -> AppResult<()> {
        self.write_edge(value, EdgeWrite::Update).await
    }

    async fn attachment_index(&self, chat: ChatId) -> AppResult<Vec<core_domain::AttachmentInfo>> {
        use sqlx::Row;
        sqlx::query(
            "SELECT a.message_id, a.ordinal, a.name, a.size, a.thumbnail IS NOT NULL AS is_image
             FROM messages m JOIN message_attachments a ON m.id = a.message_id
             WHERE m.chat_id = ? ORDER BY m.created_at, m.id, a.ordinal",
        )
        .bind(chat.to_string())
        .try_map(|row| {
            Ok(core_domain::AttachmentInfo {
                message: MessageId(codec::id(&row, "message_id")?),
                ordinal: row.try_get("ordinal")?,
                name: row.try_get("name")?,
                size: row.try_get("size")?,
                is_image: row.try_get("is_image")?,
            })
        })
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    async fn attachment_preview(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<AttachmentPreview> {
        sqlx::query(
            "SELECT message_id, name, size, thumbnail FROM message_attachments
             WHERE message_id=? AND ordinal=?",
        )
        .bind(message.to_string())
        .bind(ordinal)
        .try_map(codec::preview)
        .fetch_one(&self.pool)
        .await
        .map(|(_, preview)| preview)
        .map_err(db)
    }

    async fn attachment_previews(
        &self,
        chat: ChatId,
    ) -> AppResult<Vec<(MessageId, AttachmentPreview)>> {
        sqlx::query(
            "SELECT a.message_id, a.name, a.size, a.thumbnail
            FROM messages m JOIN message_attachments a ON m.id = a.message_id
            WHERE m.chat_id = ? ORDER BY m.created_at, m.id, a.ordinal",
        )
        .bind(chat.to_string())
        .try_map(codec::preview)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    async fn recent_documents(
        &self,
        chat: ChatId,
        exclude: Option<MessageId>,
    ) -> AppResult<Vec<(MessageId, String, String)>> {
        use sqlx::Row;
        // Fetch only text, without loading originals or thumbnails into memory.
        sqlx::query(
            "SELECT m.id, a.name, substr(f.extracted_text, 1, 4096) AS excerpt
            FROM messages m JOIN message_attachments a ON m.id=a.message_id
            JOIN attachment_files f ON f.message_id=a.message_id AND f.ordinal=a.ordinal
            WHERE m.chat_id=? AND m.id IS NOT ? AND f.extracted_text IS NOT NULL
            ORDER BY m.created_at DESC, m.id DESC, a.ordinal LIMIT 16",
        )
        .bind(chat.to_string())
        .bind(exclude.map(|v| v.to_string()))
        .try_map(|row| {
            Ok((
                MessageId(codec::id(&row, "id")?),
                row.try_get("name")?,
                row.try_get("excerpt")?,
            ))
        })
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    async fn attachment_text(&self, message: MessageId, ordinal: u32) -> AppResult<Option<String>> {
        sqlx::query_scalar(
            "SELECT extracted_text FROM attachment_files
            WHERE message_id=? AND ordinal=? AND extracted_text IS NOT NULL",
        )
        .bind(message.to_string())
        .bind(ordinal)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)
    }

    async fn attachment_bytes(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>> {
        // New converted images retain both their original and provider PNG.
        // For existing image-only records the provider encoding is all we have.
        sqlx::query_scalar(
            "SELECT COALESCE(f.original_bytes,CAST(f.extracted_text AS BLOB),i.image_bytes)
            FROM message_attachments a
            LEFT JOIN attachment_files f USING(message_id,ordinal)
            LEFT JOIN attachment_images i USING(message_id,ordinal)
            WHERE a.message_id=? AND a.ordinal=?",
        )
        .bind(message.to_string())
        .bind(ordinal)
        .fetch_optional(&self.pool)
        .await
        .map(Option::flatten)
        .map_err(db)
    }

    async fn attachment_image(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>> {
        sqlx::query_scalar(
            "SELECT image_bytes FROM attachment_images WHERE message_id = ? AND ordinal = ?",
        )
        .bind(message.to_string())
        .bind(ordinal)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)
    }

    async fn draft_previews(&self) -> AppResult<Vec<(ChatId, String)>> {
        drafts::previews(&self.pool).await
    }

    async fn discard_drafts(&self, chats: &[ChatId]) -> AppResult<()> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        for chat in chats {
            sqlx::query("DELETE FROM chat_drafts WHERE chat_id = ?")
                .bind(chat.to_string())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    async fn load_draft(&self, chat: ChatId) -> AppResult<core_domain::ChatDraft> {
        drafts::load(&self.pool, chat).await
    }

    async fn save_draft(
        &self,
        chat: ChatId,
        text: &str,
        files: Option<&[core_domain::Attachment]>,
    ) -> AppResult<()> {
        drafts::save(&self.pool, chat, text, files).await
    }

    async fn commit_with_sources(
        &self,
        extra: &[(MessageId, EdgeId)],
        value: &ChatMessage,
        records: &[crate::AttachmentRecord<'_>],
        composer: Option<ChatId>,
        receipt: Option<(core_domain::ApiServiceId, core_domain::ApiUsage)>,
    ) -> AppResult<bool> {
        if receipt.is_some() && value.role != core_domain::MessageRole::Assistant {
            return Err(AppError::Validation("Expected an assistant reply".into()));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (source, edge) = match value.origin {
            MessageOrigin::Direct => (None, None),
            MessageOrigin::Forwarded {
                source_message_id,
                source_edge_id,
            } => (
                Some(source_message_id.to_string()),
                Some(source_edge_id.to_string()),
            ),
        };
        let result = sqlx::query(
            "INSERT INTO messages (id, chat_id, role, content, model_used,
                source_message_id, source_edge_id, delivery_key, created_at)
                SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9
                WHERE NOT EXISTS (SELECT 1 FROM fan_in_sources WHERE source_message_id=?6 AND source_edge_id=?7)
                ON CONFLICT(delivery_key) DO NOTHING",
        )
        .bind(value.id.to_string())
        .bind(value.chat_id.to_string())
        .bind(tag(value.role)?)
        .bind(&value.content)
        .bind(value.model_used.as_ref().map(|id| id.0.as_str()))
        .bind(source)
        .bind(edge)
        .bind(value.origin.delivery_key())
        .bind(value.created_at)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let inserted = result.rows_affected() == 1;
        if inserted {
            for (message, edge) in extra {
                let result = sqlx::query(
                    "INSERT INTO fan_in_sources(source_message_id,source_edge_id,destination_id)
                    SELECT ?,?,? WHERE NOT EXISTS(SELECT 1 FROM messages WHERE delivery_key=?)
                    ON CONFLICT DO NOTHING",
                )
                .bind(message.to_string())
                .bind(edge.to_string())
                .bind(value.id.to_string())
                .bind(
                    MessageOrigin::Forwarded {
                        source_message_id: *message,
                        source_edge_id: *edge,
                    }
                    .delivery_key(),
                )
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                if result.rows_affected() == 0 {
                    tx.rollback().await.map_err(db)?;
                    return Ok(false);
                }
            }
            if let Some((profile, usage)) = receipt {
                api::insert_usage(
                    &mut tx,
                    api::Receipt::Reply(value.id),
                    profile,
                    usage,
                    value.chat_id,
                    value.created_at,
                )
                .await?;
            }
            if let Some(chat) = composer {
                sqlx::query("DELETE FROM chat_drafts WHERE chat_id = ?")
                    .bind(chat.to_string())
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
            for (index, record) in records.iter().enumerate() {
                let preview = record.preview;
                sqlx::query(
                    "INSERT INTO message_attachments (message_id, ordinal, name, size, thumbnail)
                    VALUES (?, ?, ?, ?, ?)",
                )
                .bind(value.id.to_string())
                .bind(index as i64)
                .bind(&preview.name)
                .bind(preview.size)
                .bind(preview.thumbnail.as_deref())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
                if record.text.is_some() || record.original.is_some() {
                    sqlx::query("INSERT INTO attachment_files(message_id, ordinal, extracted_text, original_bytes)
                        VALUES (?, ?, ?, ?)")
                        .bind(value.id.to_string()).bind(index as i64)
                        .bind(record.text).bind(record.original)
                        .execute(&mut *tx).await.map_err(db)?;
                }
                if let Some(image) = record.image {
                    sqlx::query("INSERT INTO attachment_images (message_id, ordinal, image_bytes) VALUES (?, ?, ?)")
                        .bind(value.id.to_string())
                        .bind(index as i64)
                        .bind(image)
                        .execute(&mut *tx)
                        .await
                        .map_err(db)?;
                }
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(inserted)
    }

    async fn update_message(&self, value: &ChatMessage) -> AppResult<()> {
        changed(
            sqlx::query(
                "UPDATE messages SET role = ?, content = ?, model_used = ?
            WHERE id = ? AND chat_id = ? AND delivery_key IS ?",
            )
            .bind(tag(value.role)?)
            .bind(&value.content)
            .bind(value.model_used.as_ref().map(|id| id.0.as_str()))
            .bind(value.id.to_string())
            .bind(value.chat_id.to_string())
            .bind(value.origin.delivery_key())
            .execute(&self.pool)
            .await,
            "message",
        )
    }

    async fn cache_models(
        &self,
        p: ProviderKind,
        c: AuthChannel,
        n: NodeTarget,
        models: &[ModelDescriptor],
        ts: i64,
    ) -> AppResult<()> {
        self.save_catalog(p, c, None, n, models, ts).await
    }
    async fn load_cached_models(
        &self,
        p: ProviderKind,
        c: AuthChannel,
        n: NodeTarget,
    ) -> AppResult<Vec<ModelDescriptor>> {
        self.read_catalog(p, c, None, n).await
    }
    async fn cache_agent_models(
        &self,
        a: &AgentConfig,
        models: &[ModelDescriptor],
        ts: i64,
    ) -> AppResult<()> {
        self.save_catalog(
            a.provider_kind,
            a.auth_mode.channel(),
            account(a),
            a.node_target,
            models,
            ts,
        )
        .await
    }
    async fn load_agent_models(&self, a: &AgentConfig) -> AppResult<Vec<ModelDescriptor>> {
        self.read_catalog(
            a.provider_kind,
            a.auth_mode.channel(),
            account(a),
            a.node_target,
        )
        .await
    }

    async fn get_workspace(&self, id: WorkspaceId) -> AppResult<Workspace> {
        sqlx::query("SELECT * FROM workspaces WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::workspace)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_workspaces(&self) -> AppResult<Vec<Workspace>> {
        sqlx::query("SELECT * FROM workspaces ORDER BY created_at, id")
            .try_map(codec::workspace)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn delete_workspace(&self, id: WorkspaceId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM workspaces WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "workspace",
        )
    }

    async fn get_remote_node(&self, id: NodeId) -> AppResult<RemoteNodeConfig> {
        sqlx::query("SELECT * FROM remote_nodes WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::node)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_remote_nodes(&self) -> AppResult<Vec<RemoteNodeConfig>> {
        sqlx::query("SELECT * FROM remote_nodes ORDER BY created_at, id")
            .try_map(codec::node)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn delete_remote_node(&self, id: NodeId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM remote_nodes WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "remote node",
        )
    }

    async fn get_agent(&self, id: AgentId) -> AppResult<AgentConfig> {
        sqlx::query("SELECT * FROM agents WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::agent)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_agents(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentConfig>> {
        sqlx::query("SELECT * FROM agents WHERE workspace_id = ? ORDER BY created_at, id")
            .bind(workspace.to_string())
            .try_map(codec::agent)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn delete_agent(&self, id: AgentId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM agents WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "agent",
        )
    }

    async fn get_chat(&self, id: ChatId) -> AppResult<ChatThread> {
        sqlx::query("SELECT * FROM chats WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::chat)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn chat_directory(&self) -> AppResult<Vec<(ChatThread, ChatPreferences)>> {
        sqlx::query("SELECT c.* FROM chats c ORDER BY COALESCE(
            (SELECT created_at FROM messages WHERE chat_id=c.id ORDER BY created_at DESC,id DESC LIMIT 1),
            c.created_at) DESC,c.id DESC").try_map(codec::directory_item).fetch_all(&self.pool).await.map_err(db)
    }
    async fn chat_model(&self, id: ChatId) -> AppResult<Option<ModelId>> {
        let model: Option<String> = sqlx::query_scalar("SELECT chat_model FROM chats WHERE id=?")
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
        Ok(model.map(ModelId))
    }
    async fn change_chat(&self, id: ChatId, change: &ChatChange) -> AppResult<()> {
        let id = id.to_string();
        match change {
            ChatChange::Pin(pinned) => changed(
                sqlx::query(
                    "UPDATE chats SET pinned=?1, pin_order=CASE
                    WHEN NOT ?1 THEN 0 WHEN pinned=1 THEN pin_order
                    ELSE (SELECT COALESCE(MAX(pin_order),0)+1 FROM chats WHERE pinned=1)
                    END WHERE id=?2",
                )
                .bind(pinned)
                .bind(&id)
                .execute(&self.pool)
                .await,
                "chat",
            ),
            ChatChange::PinBefore(anchor) | ChatChange::PinAfter(anchor) => {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
                let anchor = anchor.to_string();
                let target: i64 =
                    sqlx::query_scalar("SELECT pin_order FROM chats WHERE id=? AND pinned=1")
                        .bind(&anchor)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(db)?;
                if id == anchor {
                    return tx.commit().await.map_err(db);
                }
                let old: i64 = sqlx::query_scalar("SELECT pin_order FROM chats WHERE id=?")
                    .bind(&id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                // An unpinned source enters from the end. Shift only the affected interval.
                let from = if old == 0 { i64::MAX } else { old };
                let to = target + i64::from(matches!(change, ChatChange::PinAfter(_)))
                    - i64::from(from < target);
                if from != to {
                    sqlx::query(
                        "UPDATE chats SET pin_order=pin_order+?
                        WHERE pinned=1 AND pin_order BETWEEN ? AND ? AND id<>?",
                    )
                    .bind(if to < from { 1 } else { -1 })
                    .bind(from.min(to))
                    .bind(from.max(to))
                    .bind(&id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                    sqlx::query("UPDATE chats SET pinned=1,pin_order=? WHERE id=?")
                        .bind(to)
                        .bind(&id)
                        .execute(&mut *tx)
                        .await
                        .map_err(db)?;
                }
                tx.commit().await.map_err(db)
            }
            ChatChange::Group(group) => {
                let (ws, folder) = match group {
                    ChatGroup::Automatic => (None, None),
                    ChatGroup::Ungrouped => (None, Some("")),
                    ChatGroup::Project(ws) => (Some(ws.to_string()), None),
                    ChatGroup::Folder(name) => (None, Some(name.as_str())),
                };
                changed(
                    sqlx::query("UPDATE chats SET group_workspace_id=?,folder=? WHERE id=?")
                        .bind(ws)
                        .bind(folder)
                        .bind(&id)
                        .execute(&self.pool)
                        .await,
                    "chat",
                )
            }
            ChatChange::Model(model) => {
                let model = model.as_ref().map(|m| m.0.as_str());
                let mut tx = self.pool.begin().await.map_err(db)?;
                changed(
                    sqlx::query("UPDATE chats SET chat_model=? WHERE id=?")
                        .bind(model)
                        .bind(&id)
                        .execute(&mut *tx)
                        .await,
                    "chat",
                )?;
                // Seed future chats and the graph label without modifying sibling chats.
                sqlx::query("UPDATE agents SET selected_model=? WHERE id=(SELECT agent_id FROM chats WHERE id=?)")
                    .bind(model).bind(&id).execute(&mut *tx).await.map_err(db)?;
                tx.commit().await.map_err(db)
            }
        }
    }
    async fn list_chats(&self, agent: AgentId) -> AppResult<Vec<ChatThread>> {
        sqlx::query("SELECT * FROM chats WHERE agent_id = ? ORDER BY created_at, id")
            .bind(agent.to_string())
            .try_map(codec::chat)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn latest_chat(&self, agent: AgentId) -> AppResult<Option<ChatThread>> {
        sqlx::query(
            "SELECT * FROM chats WHERE agent_id = ? ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(agent.to_string())
        .try_map(codec::chat)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)
    }

    async fn delete_chat(&self, id: ChatId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM chats WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "chat",
        )
    }

    async fn get_message(&self, id: MessageId) -> AppResult<ChatMessage> {
        sqlx::query("SELECT * FROM messages WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::message)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn replay_input(&self, chat: ChatId) -> AppResult<Option<core_domain::ChatDraft>> {
        drafts::replay(&self.pool, chat).await
    }
    async fn list_messages(&self, chat: ChatId) -> AppResult<Vec<ChatMessage>> {
        sqlx::query("SELECT * FROM messages WHERE chat_id = ? ORDER BY created_at, id")
            .bind(chat.to_string())
            .try_map(codec::message)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn delete_message(&self, id: MessageId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM messages WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "message",
        )
    }

    async fn get_edge(&self, id: EdgeId) -> AppResult<AgentEdge> {
        sqlx::query("SELECT * FROM agent_edges WHERE id = ?")
            .bind(id.to_string())
            .try_map(codec::edge)
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }

    async fn list_edges(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentEdge>> {
        sqlx::query("SELECT * FROM agent_edges WHERE workspace_id = ? ORDER BY created_at, id")
            .bind(workspace.to_string())
            .try_map(codec::edge)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    async fn delete_edge(&self, id: EdgeId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM agent_edges WHERE id = ?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "edge",
        )
    }
}

fn account(agent: &AgentConfig) -> Option<&str> {
    match &agent.auth_mode {
        AuthMode::OAuth { account_key, .. } => Some(account_key),
        AuthMode::ApiKey { secret_key_name } => Some(secret_key_name),
        _ => None,
    }
}
// Namespaced channel tags preserve the original (provider, channel, node) key
// while isolating models for different OAuth grants and API services. No credentials here.
fn catalog_tag(channel: AuthChannel, account: Option<&str>) -> AppResult<String> {
    match account {
        Some(key) => Ok(format!("{}:{key}", tag(channel)?)),
        None => tag(channel),
    }
}
impl SqliteRepository {
    async fn save_catalog(
        &self,
        provider: ProviderKind,
        channel: AuthChannel,
        account: Option<&str>,
        node: NodeTarget,
        models: &[ModelDescriptor],
        updated_at: i64,
    ) -> AppResult<()> {
        if models
            .iter()
            .any(|m| m.provider_kind != provider || m.auth_channel != channel)
        {
            return Err(AppError::Storage(
                "model does not belong to cache scope".into(),
            ));
        }
        let (provider, channel, node) =
            (tag(provider)?, catalog_tag(channel, account)?, scope(node));
        let mut tx = self.pool.begin().await.map_err(db)?;
        sqlx::query("DELETE FROM cached_models WHERE provider_kind = ? AND auth_channel = ? AND node_scope = ?")
            .bind(&provider).bind(&channel).bind(&node).execute(&mut *tx).await.map_err(db)?;
        for model in models {
            sqlx::query(
                "INSERT INTO cached_models (provider_kind, auth_channel, node_scope,
                model_id, display_name, tier_hint, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&provider)
            .bind(&channel)
            .bind(&node)
            .bind(&model.model_id.0)
            .bind(&model.display_name)
            .bind(&model.tier_hint)
            .bind(updated_at)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        tx.commit().await.map_err(db)
    }

    async fn read_catalog(
        &self,
        provider: ProviderKind,
        channel: AuthChannel,
        account: Option<&str>,
        node: NodeTarget,
    ) -> AppResult<Vec<ModelDescriptor>> {
        sqlx::query(
            "SELECT * FROM cached_models WHERE provider_kind = ? AND auth_channel = ?
                      AND node_scope = ? ORDER BY model_id",
        )
        .bind(tag(provider)?)
        .bind(catalog_tag(channel, account)?)
        .bind(scope(node))
        .try_map(codec::model)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }
}
