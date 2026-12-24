use async_trait::async_trait;
use core_domain::{
    AgentConfig, AgentEdge, AgentId, AppResult, AuthChannel, ChatId, ChatMessage, ChatThread,
    EdgeId, MessageId, ModelDescriptor, NodeId, NodeTarget, ProviderKind, RemoteNodeConfig,
    Workspace, WorkspaceId,
};

/// Missing single records return AppError::NotFound. Updates preserve creation
/// time and ownership. Lists are ordered by creation time, then ID.
#[async_trait]
pub trait MeshRepository: Send + Sync {
    async fn create_workspace(&self, value: &Workspace) -> AppResult<()>;
    async fn get_workspace(&self, id: WorkspaceId) -> AppResult<Workspace>;
    async fn list_workspaces(&self) -> AppResult<Vec<Workspace>>;
    async fn update_workspace(&self, value: &Workspace) -> AppResult<()>;
    async fn delete_workspace(&self, id: WorkspaceId) -> AppResult<()>;

    async fn create_remote_node(&self, value: &RemoteNodeConfig) -> AppResult<()>;
    async fn get_remote_node(&self, id: NodeId) -> AppResult<RemoteNodeConfig>;
    async fn list_remote_nodes(&self) -> AppResult<Vec<RemoteNodeConfig>>;
    async fn update_remote_node(&self, value: &RemoteNodeConfig) -> AppResult<()>;
    async fn delete_remote_node(&self, id: NodeId) -> AppResult<()>;

    async fn create_agent(&self, value: &AgentConfig) -> AppResult<()>;
    async fn get_agent(&self, id: AgentId) -> AppResult<AgentConfig>;
    async fn list_agents(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentConfig>>;
    async fn list_all_agents(&self) -> AppResult<Vec<AgentConfig>>;
    async fn update_agent(&self, value: &AgentConfig) -> AppResult<()>;
    async fn update_agent_position(&self, id: AgentId, x: f32, y: f32) -> AppResult<()>;
    async fn delete_agent(&self, id: AgentId) -> AppResult<()>;

    async fn create_chat(&self, value: &ChatThread) -> AppResult<()>;
    async fn get_chat(&self, id: ChatId) -> AppResult<ChatThread>;
    async fn list_chats(&self, agent: AgentId) -> AppResult<Vec<ChatThread>>;
    async fn latest_chat(&self, agent: AgentId) -> AppResult<Option<ChatThread>> {
        Ok(self.list_chats(agent).await?.pop())
    }
    async fn update_chat(&self, value: &ChatThread) -> AppResult<()>;
    async fn delete_chat(&self, id: ChatId) -> AppResult<()>;

    /// Only an already delivered (source message, edge) pair returns false.
    async fn insert_message(&self, value: &ChatMessage) -> AppResult<bool>;
    /// Fast duplicate check when the receiving chat cannot accept another run.
    /// The insert remains the authority when multiple writers race.
    async fn delivery_exists(
        &self,
        source_message_id: MessageId,
        source_edge_id: EdgeId,
    ) -> AppResult<bool>;
    async fn get_message(&self, id: MessageId) -> AppResult<ChatMessage>;
    async fn list_messages(&self, chat: ChatId) -> AppResult<Vec<ChatMessage>>;
    /// Edits the payload only. Chat and delivery origin must match.
    async fn update_message(&self, value: &ChatMessage) -> AppResult<()>;
    async fn delete_message(&self, id: MessageId) -> AppResult<()>;

    async fn create_edge(&self, value: &AgentEdge) -> AppResult<()>;
    async fn get_edge(&self, id: EdgeId) -> AppResult<AgentEdge>;
    /// Only edges internal to this project.
    async fn list_edges(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentEdge>>;
    /// All internal and cross-project edges, for global routing and cycle checks.
    async fn list_all_edges(&self) -> AppResult<Vec<AgentEdge>>;
    async fn list_outgoing_edges(&self, agent: AgentId) -> AppResult<Vec<AgentEdge>>;
    async fn update_edge(&self, value: &AgentEdge) -> AppResult<()>;
    async fn delete_edge(&self, id: EdgeId) -> AppResult<()>;

    /// Atomically replace one scope. An empty slice clears that scope.
    async fn cache_models(
        &self,
        provider: ProviderKind,
        channel: AuthChannel,
        node: NodeTarget,
        models: &[ModelDescriptor],
        updated_at: i64,
    ) -> AppResult<()>;
    async fn load_cached_models(
        &self,
        provider: ProviderKind,
        channel: AuthChannel,
        node: NodeTarget,
    ) -> AppResult<Vec<ModelDescriptor>>;
}
