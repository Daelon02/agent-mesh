use core_domain::{
    AgentConfig, AgentEdge, AgentId, ChatId, ChatMessage, EdgeId, MessageId, ModelDescriptor,
    RunId, RunState, Workspace, WorkspaceId,
};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphScope {
    Project(WorkspaceId),
    AllProjects,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingApproval {
    pub source_message_id: MessageId,
    pub edge_id: EdgeId,
    pub source_chat_id: ChatId,
    pub source_agent_id: AgentId,
    pub target_agent_id: AgentId,
    pub hop: u8,
}

#[derive(Debug, Clone)]
pub struct GraphNode {
    pub agent: AgentConfig,
    pub state: RunState,
}

#[derive(Debug, Clone)]
pub struct LiveRun {
    pub chat_id: ChatId,
    pub run_id: RunId,
    pub incoming: Option<EdgeId>,
    pub queued: Vec<EdgeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FanInWaiting {
    pub target_agent_id: AgentId,
    pub received: usize,
    pub expected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct GraphSnapshot {
    pub verification_approvals: Vec<VerificationApproval>,
    pub fan_in_waiting: Vec<FanInWaiting>,
    pub knowledge_bases: Vec<core_domain::KnowledgeCollection>,
    pub kb_agent_links: Vec<core_domain::KnowledgeAgentLink>,
    pub kb_counts: std::collections::HashMap<core_domain::KnowledgeBaseId, u32>,
    pub runs: Vec<LiveRun>,
    pub workspaces: Vec<Workspace>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<AgentEdge>,
    pub pending_approvals: Vec<PendingApproval>,
    pub approval_previews: std::collections::HashMap<MessageId, Arc<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entity {
    Workspace(WorkspaceId),
    Agent(AgentId),
    Chat(ChatId),
    Edge(EdgeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approved,
    Rejected,
    Invalidated,
}

#[derive(Debug, Clone)]
pub struct VerificationApproval {
    pub id: core_domain::VerificationId,
    pub agent_id: AgentId,
    pub chat_id: ChatId,
    pub run_id: RunId,
    pub program: String,
    pub args: Vec<String>,
    pub working_dir: String,
}
#[derive(Debug, Clone)]
pub enum OrchestratorEvent {
    VerificationApprovalRequested {
        request: VerificationApproval,
    },
    VerificationApprovalClosed {
        id: core_domain::VerificationId,
    },
    VerificationFinished {
        chat_id: ChatId,
        run_id: RunId,
        attempt: u8,
        passed: bool,
        summary: String,
    },
    ApiBudgetWarning {
        spent_nanos: u64,
        warn_nanos: u64,
    },
    ApiSpendChanged,
    ProjectMemoryChanged {
        workspace_id: WorkspaceId,
    },
    FanInUpdated {
        target_agent_id: AgentId,
        received: usize,
        expected: usize,
    },
    ChatCompacted {
        chat_id: ChatId,
    },
    ToolApprovalRequested {
        call: crate::ToolApproval,
    },
    ToolFinished {
        call: crate::ToolApproval,
        success: bool,
    },
    DraftChanged {
        chat_id: ChatId,
        revision: u64,
    },
    Created(Entity),
    ChatsImported {
        agent_id: AgentId,
        count: usize,
    },
    Updated(Entity),
    SidebarProjectsUpdated,
    Deleted(Entity),
    AgentPositionUpdated {
        agent_id: AgentId,
        x: f32,
        y: f32,
    },
    ModelsUpdated {
        agent_id: AgentId,
        models: Arc<[ModelDescriptor]>,
    },
    RunStateChanged {
        agent_id: AgentId,
        chat_id: ChatId,
        run_id: RunId,
        state: RunState,
    },
    LoginProgress {
        agent_id: AgentId,
        stage: providers::LoginStage,
    },
    RunProgress {
        chat_id: ChatId,
        run_id: RunId,
        stage: providers::ReplyStage,
    },
    MessageDelta {
        chat_id: ChatId,
        run_id: RunId,
        text: Arc<str>,
    },
    MessageCommitted {
        run_id: RunId,
        message: Arc<ChatMessage>,
    },
    PendingApprovalCreated {
        approval: PendingApproval,
    },
    PendingApprovalResolved {
        approval: PendingApproval,
        decision: ApprovalDecision,
    },
    ForwardingQueued {
        source_message_id: MessageId,
        edge_id: EdgeId,
        target_chat_id: ChatId,
    },
    RoutingFailed {
        source_message_id: MessageId,
        edge_id: Option<EdgeId>,
    },
}
