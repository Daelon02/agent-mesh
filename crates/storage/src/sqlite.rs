use async_trait::async_trait;
use core_domain::{
    would_create_cycle_from_pairs, AgentConfig, AgentEdge, AgentId, AppError, AppResult,
    AuthChannel, AuthMode, ChatId, ChatMessage, ChatThread, EdgeId, MessageId, MessageOrigin,
    ModelDescriptor, NodeId, NodeTarget, ProviderKind, RemoteNodeConfig, Workspace, WorkspaceId,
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
        sqlx::migrate!("../../migrations")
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
                  edge_mode_json, transform_template, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            EdgeWrite::Update => sqlx::query(
                "UPDATE agent_edges SET workspace_id = ?2, source_agent_id = ?3, target_agent_id = ?4,
                  edge_mode_json = ?5, transform_template = ?6 WHERE id = ?1"),
        };
        let query = query
            .bind(edge.id.to_string())
            .bind(edge.workspace_id.map(|id| id.to_string()))
            .bind(edge.source_agent_id.to_string())
            .bind(edge.target_agent_id.to_string())
            .bind(encode(&edge.mode)?)
            .bind(&edge.transform_template);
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
    async fn delivery_exists(
        &self,
        source_message_id: MessageId,
        source_edge_id: EdgeId,
    ) -> AppResult<bool> {
        let origin = MessageOrigin::Forwarded {
            source_message_id,
            source_edge_id,
        };
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM messages WHERE delivery_key = ?)")
            .bind(origin.delivery_key())
            .fetch_one(&self.pool)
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
        changed(
            sqlx::query("UPDATE workspaces SET name = ? WHERE id = ?")
                .bind(&value.name)
                .bind(value.id.to_string())
                .execute(&self.pool)
                .await,
            "workspace",
        )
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
            node_target_json, selected_model, system_prompt, canvas_x, canvas_y, created_at)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
        .bind(value.created_at)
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
             node_target_json = ?, selected_model = ?, system_prompt = ?, canvas_x = ?, canvas_y = ?
             WHERE id = ? AND workspace_id = ?",
            )
            .bind(&value.name)
            .bind(tag(value.provider_kind)?)
            .bind(encode(&value.auth_mode)?)
            .bind(encode(&value.node_target)?)
            .bind(value.selected_model.as_ref().map(|id| id.0.as_str()))
            .bind(&value.system_prompt)
            .bind(value.canvas_x)
            .bind(value.canvas_y)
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

    async fn insert_message(&self, value: &ChatMessage) -> AppResult<bool> {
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
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(delivery_key) DO NOTHING",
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
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(result.rows_affected() == 1)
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
        provider: ProviderKind,
        channel: AuthChannel,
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
        let (provider, channel, node) = (tag(provider)?, tag(channel)?, scope(node));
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

    async fn load_cached_models(
        &self,
        provider: ProviderKind,
        channel: AuthChannel,
        node: NodeTarget,
    ) -> AppResult<Vec<ModelDescriptor>> {
        sqlx::query(
            "SELECT * FROM cached_models WHERE provider_kind = ? AND auth_channel = ?
                      AND node_scope = ? ORDER BY model_id",
        )
        .bind(tag(provider)?)
        .bind(tag(channel)?)
        .bind(scope(node))
        .try_map(codec::model)
        .fetch_all(&self.pool)
        .await
        .map_err(db)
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
