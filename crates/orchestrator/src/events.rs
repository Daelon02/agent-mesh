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

#[derive(Debug)]
pub struct GraphNode {
    pub agent: AgentConfig,
    pub state: RunState,
}

#[derive(Debug)]
pub struct GraphSnapshot {
    pub workspaces: Vec<Workspace>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<AgentEdge>,
    pub pending_approvals: Vec<PendingApproval>,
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
pub enum OrchestratorEvent {
    Created(Entity),
    Updated(Entity),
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
