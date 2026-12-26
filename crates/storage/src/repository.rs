use async_trait::async_trait;
use core_domain::{
    AgentConfig, AgentEdge, AgentId, AppResult, Attachment, AttachmentPreview, AuthChannel,
    ChatChange, ChatDraft, ChatGroup, ChatId, ChatMessage, ChatPreferences, ChatThread, EdgeId,
    MessageId, ModelDescriptor, ModelId, NodeId, NodeTarget, ProviderKind, RemoteNodeConfig,
    SidebarProject, Workspace, WorkspaceId,
};

/// Borrowed parts of a message attachment allowed in local history.
pub struct AttachmentRecord<'a> {
    pub preview: &'a AttachmentPreview,
    pub image: Option<&'a [u8]>,
    pub text: Option<&'a str>,
    pub original: Option<&'a [u8]>,
}

/// Both ends of a persisted delivery, independent of subsequent edge edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageLink {
    pub source: MessageId,
    pub source_chat: ChatId,
    pub source_agent: AgentId,
    pub target: MessageId,
    pub target_chat: ChatId,
    pub target_agent: AgentId,
    pub edge: EdgeId,
}

/// Missing single records return AppError::NotFound. Updates preserve creation
/// time and ownership. Lists are ordered by creation time, then ID.
#[async_trait]
pub trait MeshRepository:
    Send + Sync + crate::PluginRepository + crate::ApiServiceRepository + crate::KnowledgeRepository
{
    async fn list_project_memory(
        &self,
        workspace: WorkspaceId,
    ) -> AppResult<Vec<core_domain::ProjectMemoryEntry>>;
    async fn save_project_memory(&self, entry: &core_domain::ProjectMemoryEntry) -> AppResult<()>;
    async fn delete_project_memory(
        &self,
        id: core_domain::ProjectMemoryId,
    ) -> AppResult<WorkspaceId>;
    async fn load_chat_summary(&self, chat: ChatId) -> AppResult<Option<core_domain::ChatSummary>>;
    async fn save_chat_summary(&self, summary: &core_domain::ChatSummary) -> AppResult<()>;
    async fn clear_chat_summary(&self, chat: ChatId) -> AppResult<()>;
    async fn save_tool_artifact(
        &self,
        artifact: &core_domain::ToolArtifact,
        output: &str,
    ) -> AppResult<()>;
    async fn tool_artifacts(&self, chat: ChatId) -> AppResult<Vec<core_domain::ToolArtifact>>;
    async fn tool_output(&self, chat: ChatId, id: core_domain::ToolCallId) -> AppResult<String>;
    async fn load_settings(&self) -> AppResult<core_domain::AppSettings>;
    async fn save_settings(&self, settings: &core_domain::AppSettings) -> AppResult<()>;
    async fn create_workspace(&self, value: &Workspace) -> AppResult<()>;
    async fn get_workspace(&self, id: WorkspaceId) -> AppResult<Workspace>;
    async fn list_workspaces(&self) -> AppResult<Vec<Workspace>>;
    async fn update_workspace(&self, value: &Workspace) -> AppResult<()>;
    async fn delete_workspace(&self, id: WorkspaceId) -> AppResult<()>;
    async fn sidebar_projects(&self) -> AppResult<Vec<SidebarProject>>;
    async fn save_project_order(&self, order: &[(ChatGroup, bool)]) -> AppResult<()>;
    async fn rename_sidebar_folder(&self, key: &str, label: &str) -> AppResult<()>;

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

    /// Write exactly the selected snapshots as a single transaction.
    async fn import_chats(
        &self,
        agent: AgentId,
        chats: &[&crate::history::Conversation],
        now: i64,
    ) -> AppResult<crate::history::ImportResult>;
    async fn imported_message_count(&self, chat: ChatId) -> AppResult<usize>;
    /// Atomically snapshot the source through the selected message, inclusive.
    async fn fork_chat(
        &self,
        source: ChatId,
        through: MessageId,
        branch: &ChatThread,
    ) -> AppResult<()>;
    async fn latest_assistant(&self, chat: ChatId) -> AppResult<Option<ChatMessage>>;
    async fn create_chat(&self, value: &ChatThread) -> AppResult<()>;
    async fn get_chat(&self, id: ChatId) -> AppResult<ChatThread>;
    /// All sidebar metadata, newest activity first. Includes no message bodies.
    async fn chat_directory(&self) -> AppResult<Vec<(ChatThread, ChatPreferences)>>;
    async fn change_chat(&self, id: ChatId, change: &ChatChange) -> AppResult<()>;
    async fn chat_model(&self, id: ChatId) -> AppResult<Option<ModelId>>;
    async fn list_chats(&self, agent: AgentId) -> AppResult<Vec<ChatThread>>;
    async fn latest_chat(&self, agent: AgentId) -> AppResult<Option<ChatThread>> {
        Ok(self.list_chats(agent).await?.pop())
    }
    async fn update_chat(&self, value: &ChatThread) -> AppResult<()>;
    async fn delete_chat(&self, id: ChatId) -> AppResult<()>;

    /// Only an already delivered (source message, edge) pair returns false.
    async fn insert_message(&self, value: &ChatMessage) -> AppResult<bool> {
        self.insert_with_previews(value, &[]).await
    }
    async fn insert_with_previews(
        &self,
        value: &ChatMessage,
        previews: &[AttachmentPreview],
    ) -> AppResult<bool> {
        let records: Vec<_> = previews
            .iter()
            .map(|preview| AttachmentRecord {
                preview,
                image: None,
                text: None,
                original: None,
            })
            .collect();
        self.insert_with_attachments(value, &records).await
    }
    async fn insert_with_attachments(
        &self,
        value: &ChatMessage,
        records: &[AttachmentRecord<'_>],
    ) -> AppResult<bool> {
        self.commit_input(value, records, None).await
    }
    /// Consume the originating composer only if the message was inserted.
    async fn commit_input(
        &self,
        value: &ChatMessage,
        records: &[AttachmentRecord<'_>],
        composer: Option<ChatId>,
    ) -> AppResult<bool> {
        self.commit_message(value, records, composer, None).await
    }

    /// Store the receipt and assistant reply in the same transaction.
    async fn commit_message(
        &self,
        value: &ChatMessage,
        records: &[AttachmentRecord<'_>],
        composer: Option<ChatId>,
        receipt: Option<(core_domain::ApiServiceId, core_domain::ApiUsage)>,
    ) -> AppResult<bool> {
        self.commit_with_sources(&[], value, records, composer, receipt)
            .await
    }

    async fn commit_with_sources(
        &self,
        extra: &[(MessageId, EdgeId)],
        value: &ChatMessage,
        records: &[AttachmentRecord<'_>],
        composer: Option<ChatId>,
        receipt: Option<(core_domain::ApiServiceId, core_domain::ApiUsage)>,
    ) -> AppResult<bool>;
    /// Bounded excerpts for the chat directory. No attachment bodies or thumbnails.
    async fn draft_previews(&self) -> AppResult<Vec<(ChatId, String)>>;
    /// Clear exactly the confirmed drafts and their attachments in a single transaction.
    async fn discard_drafts(&self, chats: &[ChatId]) -> AppResult<()>;
    async fn load_draft(&self, chat: ChatId) -> AppResult<ChatDraft>;
    /// None preserves stored files on text edits. Some(&[]) removes them.
    async fn save_draft(
        &self,
        chat: ChatId,
        text: &str,
        files: Option<&[Attachment]>,
    ) -> AppResult<()>;
    async fn attachment_text(&self, message: MessageId, ordinal: u32) -> AppResult<Option<String>>;
    async fn recent_documents(
        &self,
        chat: ChatId,
        exclude: Option<MessageId>,
    ) -> AppResult<Vec<(MessageId, String, String)>>;
    async fn attachment_bytes(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>>;
    async fn attachment_image(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>>;
    async fn attachment_index(&self, chat: ChatId) -> AppResult<Vec<core_domain::AttachmentInfo>>;
    async fn attachment_preview(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<AttachmentPreview>;
    async fn attachment_previews(
        &self,
        chat: ChatId,
    ) -> AppResult<Vec<(MessageId, AttachmentPreview)>>;
    /// Fast duplicate check when the receiving chat cannot accept another run.
    /// The insert remains the authority when multiple writers race.
    async fn delivery_exists(
        &self,
        source_message_id: MessageId,
        source_edge_id: EdgeId,
    ) -> AppResult<bool>;
    async fn get_message(&self, id: MessageId) -> AppResult<ChatMessage>;
    async fn replay_input(&self, chat: ChatId) -> AppResult<Option<core_domain::ChatDraft>>;
    async fn list_messages(&self, chat: ChatId) -> AppResult<Vec<ChatMessage>>;
    async fn message_links(&self, chat: ChatId) -> AppResult<Vec<MessageLink>>;
    /// Edits the payload only. Chat and delivery origin must match.
    async fn update_message(&self, value: &ChatMessage) -> AppResult<()>;
    async fn delete_message(&self, id: MessageId) -> AppResult<()>;

    async fn create_edge(&self, value: &AgentEdge) -> AppResult<()>;
    async fn get_edge(&self, id: EdgeId) -> AppResult<AgentEdge>;
    /// Only edges internal to this project.
    async fn list_edges(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentEdge>>;
    /// All internal and cross-project edges, for global routing and cycle checks.
    async fn list_all_edges(&self) -> AppResult<Vec<AgentEdge>>;
    async fn list_incoming_edges(&self, target: AgentId) -> AppResult<Vec<AgentEdge>>;
    async fn list_outgoing_edges(&self, agent: AgentId) -> AppResult<Vec<AgentEdge>>;
    async fn update_edge(&self, value: &AgentEdge) -> AppResult<()>;
    async fn delete_edge(&self, id: EdgeId) -> AppResult<()>;

    /// Atomically replace one scope. An empty slice clears that scope.
    async fn cache_agent_models(
        &self,
        agent: &AgentConfig,
        models: &[ModelDescriptor],
        updated_at: i64,
    ) -> AppResult<()>;
    async fn load_agent_models(&self, agent: &AgentConfig) -> AppResult<Vec<ModelDescriptor>>;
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
