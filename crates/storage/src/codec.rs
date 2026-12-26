use core_domain::{
    AgentConfig, AgentEdge, AgentId, AppError, AppResult, ChatGroup, ChatId, ChatMessage,
    ChatPreferences, ChatThread, EdgeId, MessageId, MessageOrigin, ModelDescriptor, ModelId,
    NodeId, NodeTarget, RemoteNodeConfig, Workspace, WorkspaceId,
};
use serde::{de::DeserializeOwned, Serialize};
use sqlx::{sqlite::SqliteRow, Row};
use uuid::Uuid;

pub(super) fn encode(value: &impl Serialize) -> AppResult<String> {
    serde_json::to_string(value).map_err(|e| AppError::Storage(e.to_string()))
}

// Unit variants use their Serde names in plain TEXT columns.
pub(super) fn tag(value: impl Serialize) -> AppResult<String> {
    match serde_json::to_value(value).map_err(|e| AppError::Storage(e.to_string()))? {
        serde_json::Value::String(name) => Ok(name),
        _ => Err(AppError::Storage("expected a unit variant".into())),
    }
}

pub(super) fn scope(node: NodeTarget) -> String {
    match node {
        NodeTarget::Local => "local".into(),
        NodeTarget::Remote { node_id } => node_id.to_string(),
    }
}

fn decode(err: impl Into<sqlx::error::BoxDynError>) -> sqlx::Error {
    sqlx::Error::Decode(err.into())
}

pub(super) fn id(row: &SqliteRow, column: &str) -> sqlx::Result<Uuid> {
    Uuid::try_parse(row.try_get(column)?).map_err(decode)
}

pub(super) fn preview(row: SqliteRow) -> sqlx::Result<(MessageId, core_domain::AttachmentPreview)> {
    Ok((
        MessageId(id(&row, "message_id")?),
        core_domain::AttachmentPreview {
            name: row.try_get("name")?,
            size: row.try_get("size")?,
            thumbnail: row
                .try_get::<Option<Vec<u8>>, _>("thumbnail")?
                .map(Into::into),
        },
    ))
}

pub(super) fn link(row: SqliteRow) -> sqlx::Result<crate::MessageLink> {
    Ok(crate::MessageLink {
        source: MessageId(id(&row, "src")?),
        source_chat: ChatId(id(&row, "src_chat")?),
        source_agent: AgentId(id(&row, "src_agent")?),
        target: MessageId(id(&row, "dst")?),
        target_chat: ChatId(id(&row, "dst_chat")?),
        target_agent: AgentId(id(&row, "dst_agent")?),
        edge: EdgeId(id(&row, "edge")?),
    })
}

pub(super) fn variant<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> sqlx::Result<T> {
    serde_json::from_value(serde_json::Value::String(row.try_get(column)?)).map_err(decode)
}

fn json<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> sqlx::Result<T> {
    serde_json::from_str(row.try_get(column)?).map_err(decode)
}

pub(super) fn sidebar_project(row: SqliteRow) -> sqlx::Result<core_domain::SidebarProject> {
    let key = match row.try_get::<Option<String>, _>("folder_key")? {
        Some(key) => ChatGroup::Folder(key),
        None => ChatGroup::Project(WorkspaceId(id(&row, "workspace_id")?)),
    };
    Ok(core_domain::SidebarProject {
        key,
        pinned: row.try_get("pinned")?,
        folder_label: row.try_get("folder_label")?,
        position: row.try_get("position")?,
    })
}

pub(super) fn workspace(row: SqliteRow) -> sqlx::Result<Workspace> {
    Ok(Workspace {
        id: WorkspaceId(id(&row, "id")?),
        name: row.try_get("name")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn node(row: SqliteRow) -> sqlx::Result<RemoteNodeConfig> {
    Ok(RemoteNodeConfig {
        id: NodeId(id(&row, "id")?),
        name: row.try_get("name")?,
        ws_url: row.try_get("ws_url")?,
        token_secret_key: row.try_get("token_secret_key")?,
        platform: variant(&row, "platform")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn agent(row: SqliteRow) -> sqlx::Result<AgentConfig> {
    Ok(AgentConfig {
        verification_gate: row
            .try_get::<Option<&str>, _>("verification_gate")?
            .map(|s| {
                let gate: core_domain::VerificationGateConfig =
                    serde_json::from_str(s).map_err(|_| decode("Invalid verification gate"))?;
                gate.validate()
                    .map_err(|_| decode("Invalid verification gate"))?;
                Ok::<_, sqlx::Error>(gate)
            })
            .transpose()?,
        fan_in_policy: variant(&row, "fan_in_policy")?,
        id: AgentId(id(&row, "id")?),
        workspace_id: WorkspaceId(id(&row, "workspace_id")?),
        name: row.try_get("name")?,
        provider_kind: variant(&row, "provider_kind")?,
        auth_mode: json(&row, "auth_mode_json")?,
        node_target: json(&row, "node_target_json")?,
        selected_model: row
            .try_get::<Option<String>, _>("selected_model")?
            .map(ModelId),
        system_prompt: row.try_get("system_prompt")?,
        canvas_x: row.try_get("canvas_x")?,
        canvas_y: row.try_get("canvas_y")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn directory_item(row: SqliteRow) -> sqlx::Result<(ChatThread, ChatPreferences)> {
    let group = match (
        row.try_get::<Option<String>, _>("group_workspace_id")?,
        row.try_get::<Option<String>, _>("folder")?,
    ) {
        (Some(ws), _) => ChatGroup::Project(WorkspaceId(Uuid::try_parse(&ws).map_err(decode)?)),
        (_, Some(name)) if name.is_empty() => ChatGroup::Ungrouped,
        (_, Some(name)) => ChatGroup::Folder(name),
        _ => ChatGroup::Automatic,
    };
    let prefs = ChatPreferences {
        pinned: row.try_get("pinned")?,
        pin_order: row.try_get("pin_order")?,
        model: row.try_get::<Option<String>, _>("chat_model")?.map(ModelId),
        group,
        folder_hint: row.try_get("folder_hint")?,
    };
    Ok((chat(row)?, prefs))
}

pub(super) fn chat(row: SqliteRow) -> sqlx::Result<ChatThread> {
    Ok(ChatThread {
        id: ChatId(id(&row, "id")?),
        agent_id: AgentId(id(&row, "agent_id")?),
        title: row.try_get("title")?,
        external_thread_id: row.try_get("external_thread_id")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn endpoints(row: SqliteRow) -> sqlx::Result<(AgentId, AgentId)> {
    Ok((
        AgentId(id(&row, "source_agent_id")?),
        AgentId(id(&row, "target_agent_id")?),
    ))
}

pub(super) fn edge(row: SqliteRow) -> sqlx::Result<AgentEdge> {
    Ok(AgentEdge {
        handoff_format: variant(&row, "handoff_format")?,
        id: EdgeId(id(&row, "id")?),
        workspace_id: row
            .try_get::<Option<&str>, _>("workspace_id")?
            .map(Uuid::try_parse)
            .transpose()
            .map_err(decode)?
            .map(WorkspaceId),
        source_agent_id: AgentId(id(&row, "source_agent_id")?),
        target_agent_id: AgentId(id(&row, "target_agent_id")?),
        mode: json(&row, "edge_mode_json")?,
        transform_template: row.try_get("transform_template")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn message(row: SqliteRow) -> sqlx::Result<ChatMessage> {
    let origin = match (
        row.try_get::<Option<&str>, _>("source_message_id")?,
        row.try_get::<Option<&str>, _>("source_edge_id")?,
    ) {
        (None, None) => MessageOrigin::Direct,
        (Some(message), Some(edge)) => MessageOrigin::Forwarded {
            source_message_id: MessageId(Uuid::try_parse(message).map_err(decode)?),
            source_edge_id: EdgeId(Uuid::try_parse(edge).map_err(decode)?),
        },
        _ => return Err(decode("incomplete message origin")),
    };
    Ok(ChatMessage {
        id: MessageId(id(&row, "id")?),
        chat_id: ChatId(id(&row, "chat_id")?),
        role: variant(&row, "role")?,
        content: row.try_get("content")?,
        model_used: row.try_get::<Option<String>, _>("model_used")?.map(ModelId),
        origin,
        created_at: row.try_get("created_at")?,
    })
}

pub(super) fn model(row: SqliteRow) -> sqlx::Result<ModelDescriptor> {
    Ok(ModelDescriptor {
        provider_kind: variant(&row, "provider_kind")?,
        auth_channel: match row.try_get::<&str, _>("auth_channel")?.split_once(':') {
            Some(("OAuth", _)) => core_domain::AuthChannel::OAuth,
            Some(("ApiKey", _)) => core_domain::AuthChannel::ApiKey,
            _ => variant(&row, "auth_channel")?,
        },
        model_id: ModelId(row.try_get("model_id")?),
        display_name: row.try_get("display_name")?,
        tier_hint: row.try_get("tier_hint")?,
    })
}
