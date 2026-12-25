//! Shared Tokio orchestration. Cloning the handle shares chat admission,
//! run cancellation, pending approvals and the broadcast channel.

mod catalog;
mod drafts;
pub use drafts::{DraftKey, DraftVersion};
mod events;
mod plugins;
mod registry;
pub use plugins::*;
mod routing;
mod runs;

pub use events::*;
pub use registry::{ProviderFactory, ProviderRegistry};
pub use routing::render_forwarded_prompt;

use core_domain::{
    AgentConfig, AgentId, AppError, AppResult, ChatId, EdgeId, MessageId, RunId, RunState,
    WorkspaceId,
};
use providers::{AgentProvider, CancellationToken};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use storage::MeshRepository;
use tokio::sync::{broadcast, Mutex, Notify};

const EVENT_BACKLOG: usize = 1024;
type Delivery = (MessageId, EdgeId);

#[derive(Clone)]
pub struct MeshOrchestrator {
    repo: Arc<dyn MeshRepository>,
    factory: Arc<dyn ProviderFactory>,
    mcp: Arc<McpManager>,
    events: broadcast::Sender<OrchestratorEvent>,
    drafts: Arc<Mutex<HashMap<ChatId, DraftVersion>>>,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
}

#[derive(Default)]
struct State {
    active: HashMap<ChatId, ActiveRun>,
    last: HashMap<AgentId, RunState>,
    pending: HashMap<Delivery, (PendingApproval, Arc<str>)>,
    // Includes post-commit routing, so wait_idle cannot return between hops.
    workers: usize,
}

struct ActiveRun {
    incoming: Option<EdgeId>,
    queue: VecDeque<routing::QueuedForward>,
    agent: AgentId,
    workspace: WorkspaceId,
    run_id: RunId,
    cancel: CancellationToken,
}

fn now_ms() -> AppResult<i64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| AppError::Storage("clock precedes Unix epoch".into()))?;
    i64::try_from(elapsed.as_millis())
        .map_err(|_| AppError::Storage("timestamp out of range".into()))
}

fn validate_text(text: &str) -> AppResult<()> {
    if text.trim().is_empty() || text.contains('\0') {
        return Err(AppError::Validation("text is empty or contains NUL".into()));
    }
    Ok(())
}

impl MeshOrchestrator {
    pub fn new(repo: Arc<dyn MeshRepository>, factory: Arc<dyn ProviderFactory>) -> Self {
        let (events, _) = broadcast::channel(EVENT_BACKLOG);
        Self {
            repo,
            mcp: Arc::new(McpManager::new(factory.secret_store(), events.clone())),
            factory,
            events,
            drafts: Arc::default(),
            state: Arc::default(),
            changed: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<OrchestratorEvent> {
        self.events.subscribe()
    }

    fn emit(&self, event: OrchestratorEvent) {
        // A UI subscriber is optional. Never trace event payloads.
        let _ = self.events.send(event);
    }

    fn provider(&self, agent: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        let provider = self.factory.resolve(agent)?;
        if provider.provider_kind() != agent.provider_kind
            || provider.auth_channel() != agent.auth_mode.channel()
        {
            return Err(AppError::Validation(
                "provider does not match agent configuration".into(),
            ));
        }
        Ok(provider)
    }

    /// Wait for started generations and their automatic deliveries. Manual
    /// approvals do not hold the engine open.
    pub async fn wait_idle(&self) {
        loop {
            let changed = self.changed.notified();
            if self.state.lock().await.workers == 0 {
                return;
            }
            changed.await;
        }
    }
}
