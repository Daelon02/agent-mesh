use serde::{Deserialize, Serialize};

use crate::{
    AgentId, AuthChannel, AuthMode, ChatId, EdgeId, EdgeMode, MessageId, MessageRole, ModelId,
    NodeId, NodePlatform, NodeTarget, ProviderKind, WorkspaceId,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteNodeConfig {
    pub id: NodeId,
    pub name: String,
    pub ws_url: String,
    /// Name of the token's OS keyring entry.
    pub token_secret_key: String,
    pub platform: NodePlatform,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelDescriptor {
    pub provider_kind: ProviderKind,
    pub auth_channel: AuthChannel,
    pub model_id: ModelId,
    pub display_name: String,
    pub tier_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    #[serde(default)]
    pub verification_gate: Option<crate::VerificationGateConfig>,
    #[serde(default)]
    pub fan_in_policy: FanInPolicy,
    pub id: AgentId,
    pub workspace_id: WorkspaceId,
    pub name: String,
    pub provider_kind: ProviderKind,
    pub auth_mode: AuthMode,
    pub node_target: NodeTarget,
    pub selected_model: Option<ModelId>,
    pub system_prompt: String,
    pub canvas_x: f32,
    pub canvas_y: f32,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatThread {
    pub id: ChatId,
    pub agent_id: AgentId,
    pub title: String,
    pub external_thread_id: Option<String>,
    pub created_at: i64,
}

/// Both lineage columns must be present together for a forwarded message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageOrigin {
    Direct,
    Forwarded {
        source_message_id: MessageId,
        source_edge_id: EdgeId,
    },
}

impl MessageOrigin {
    /// A retry on the same edge has the same key even with a new destination message ID.
    pub fn delivery_key(self) -> Option<String> {
        match self {
            Self::Direct => None,
            Self::Forwarded {
                source_message_id,
                source_edge_id,
            } => Some(format!("{source_message_id}:{source_edge_id}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: MessageId,
    pub chat_id: ChatId,
    pub role: MessageRole,
    pub content: String,
    pub model_used: Option<ModelId>,
    pub origin: MessageOrigin,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEdge {
    #[serde(default)]
    pub handoff_format: HandoffFormat,
    pub id: EdgeId,
    /// Some for agents in the same project, None for cross-project links.
    pub workspace_id: Option<WorkspaceId>,
    pub source_agent_id: AgentId,
    pub target_agent_id: AgentId,
    pub mode: EdgeMode,
    pub transform_template: Option<String>,
    pub created_at: i64,
}

/// Sidebar grouping is independent of the agent that owns the conversation.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub enum ChatGroup {
    #[default]
    Automatic,
    Project(WorkspaceId),
    Folder(String),
    Ungrouped,
}

/// Persistent layout for real projects and automatically discovered folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarProject {
    pub key: ChatGroup,
    pub pinned: bool,
    pub folder_label: Option<String>,
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatPreferences {
    pub pinned: bool,
    pub pin_order: i64,
    pub model: Option<ModelId>,
    pub group: ChatGroup,
    pub folder_hint: Option<String>,
}

#[derive(Clone, Debug)]
pub enum ChatChange {
    Pin(bool),
    PinBefore(ChatId),
    PinAfter(ChatId),
    Group(ChatGroup),
    Model(Option<ModelId>),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum FanInPolicy {
    #[default]
    Immediate,
    WaitForAllUpstream,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum HandoffFormat {
    #[default]
    FullText,
    StructuredBrief,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MemoryKind {
    Decision,
    Constraint,
    Stack,
    Pitfall,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectMemoryEntry {
    pub id: crate::ProjectMemoryId,
    pub workspace_id: WorkspaceId,
    pub kind: MemoryKind,
    pub title: String,
    pub content: String,
    pub source_message_id: Option<MessageId>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ProjectMemoryEntry {
    pub const TITLE_LIMIT: usize = 160;
    pub const CONTENT_LIMIT: usize = 4096;
    pub fn validate(&self) -> crate::AppResult<()> {
        for (s, limit) in [
            (&self.title, Self::TITLE_LIMIT),
            (&self.content, Self::CONTENT_LIMIT),
        ] {
            if s.trim().is_empty()
                || s.chars().count() > limit
                || s.chars().any(char::is_control)
                || crate::contains_credentials(s)
            {
                return Err(crate::AppError::Validation(
                    "Invalid memory entry or inline credentials".into(),
                ));
            }
        }
        Ok(())
    }
}
