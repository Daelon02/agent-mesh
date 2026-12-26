use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! uuid_id {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

uuid_id!(WorkspaceId);
uuid_id!(ProjectMemoryId);
uuid_id!(KnowledgeBaseId);
uuid_id!(KnowledgeDocumentId);
uuid_id!(KnowledgeChunkId);
uuid_id!(AgentId);
uuid_id!(ApiServiceId);
uuid_id!(ChatId);
uuid_id!(MessageId);
uuid_id!(EdgeId);
uuid_id!(NodeId);
uuid_id!(RunId);
uuid_id!(McpServerId);
uuid_id!(SkillId);
uuid_id!(MarketplaceId);
uuid_id!(VerificationId);
uuid_id!(ToolCallId);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelId(pub String);

impl std::fmt::Display for ModelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
