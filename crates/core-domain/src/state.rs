use serde::{Deserialize, Serialize};

use crate::{EdgeId, MessageId, NodeId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    Antigravity,
    ChatGpt,
    ClaudeDesktop,
    Gemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthChannel {
    Subscription,
    OAuth,
    ApiKey,
    WebSubscription,
    LocalDesktop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthMode {
    /// The official local client owns authentication and subscription billing.
    Subscription { session: SessionState },
    /// Local lookup key only. Credentials are held by SecretStore.
    OAuth {
        account_key: String,
        session: SessionState,
    },
    /// Name of an entry in the OS keyring. Never store the API key here.
    ApiKey { secret_key_name: String },
    WebSubscription {
        profile_name: String,
        session: SessionState,
    },
    LocalDesktop {
        endpoint: Option<String>,
        session: SessionState,
    },
}

impl AuthMode {
    pub fn channel(&self) -> AuthChannel {
        match self {
            Self::Subscription { .. } => AuthChannel::Subscription,
            Self::OAuth { .. } => AuthChannel::OAuth,
            Self::ApiKey { .. } => AuthChannel::ApiKey,
            Self::WebSubscription { .. } => AuthChannel::WebSubscription,
            Self::LocalDesktop { .. } => AuthChannel::LocalDesktop,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionState {
    Disconnected,
    AwaitingManualLogin,
    Ready,
    Expired,
    Faulted { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeTarget {
    Local,
    Remote { node_id: NodeId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodePlatform {
    Windows,
    MacOs,
    Linux,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteNodeStatus {
    Offline,
    Connecting,
    Online { latency_ms: u64 },
    AuthFailed,
    Error { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EdgeMode {
    Manual,
    RequireApproval,
    Auto { max_hops: u8 },
}

impl EdgeMode {
    pub fn allows_auto_delivery(self, hop: u8) -> bool {
        matches!(self, Self::Auto { max_hops } if hop < max_hops)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Idle,
    Queued,
    Streaming,
    PendingApproval {
        edge_id: EdgeId,
        source_message_id: MessageId,
    },
    Completed,
    Cancelled,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}
