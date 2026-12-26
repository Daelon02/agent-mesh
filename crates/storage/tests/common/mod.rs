use core_domain::*;
use storage::{MeshRepository, SqliteRepository};
use uuid::Uuid;

pub const NOW: i64 = 1_800_000_000_123;
pub const FIRST: WorkspaceId = WorkspaceId(Uuid::from_u128(1));
pub const SECOND: WorkspaceId = WorkspaceId(Uuid::from_u128(2));
pub const A: AgentId = AgentId(Uuid::from_u128(3));
pub const B: AgentId = AgentId(Uuid::from_u128(4));
pub const C: AgentId = AgentId(Uuid::from_u128(5));

pub async fn memory() -> AppResult<SqliteRepository> {
    SqliteRepository::connect_and_migrate("sqlite::memory:").await
}

pub fn workspace(id: WorkspaceId) -> Workspace {
    Workspace {
        id,
        name: format!("Проєкт {id}"),
        created_at: NOW,
    }
}

pub fn agent(id: AgentId, workspace_id: WorkspaceId, provider_kind: ProviderKind) -> AgentConfig {
    AgentConfig {
        verification_gate: None,
        fan_in_policy: Default::default(),
        id,
        workspace_id,
        name: format!("agent {id}"),
        provider_kind,
        auth_mode: AuthMode::WebSubscription {
            profile_name: id.to_string(),
            session: SessionState::Ready,
        },
        node_target: NodeTarget::Local,
        selected_model: None,
        system_prompt: "What's new? '); DROP TABLE agents; --".into(),
        canvas_x: -0.25,
        canvas_y: 10.5,
        created_at: NOW,
    }
}

pub async fn projects(repo: &dyn MeshRepository) -> AppResult<()> {
    repo.create_workspace(&workspace(FIRST)).await?;
    repo.create_workspace(&workspace(SECOND)).await?;
    repo.create_agent(&agent(A, FIRST, ProviderKind::Antigravity))
        .await?;
    repo.create_agent(&agent(B, FIRST, ProviderKind::ChatGpt))
        .await?;
    repo.create_agent(&agent(C, SECOND, ProviderKind::ClaudeDesktop))
        .await
}

pub fn edge(
    id: u128,
    source: AgentId,
    target: AgentId,
    workspace_id: Option<WorkspaceId>,
) -> AgentEdge {
    AgentEdge {
        handoff_format: Default::default(),
        id: EdgeId(Uuid::from_u128(id)),
        workspace_id,
        source_agent_id: source,
        target_agent_id: target,
        mode: EdgeMode::Manual,
        transform_template: None,
        created_at: NOW,
    }
}
