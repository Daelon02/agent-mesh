use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

use async_trait::async_trait;
use core_domain::*;
use orchestrator::{MeshOrchestrator, OrchestratorEvent, ProviderFactory};
use providers::{
    AgentProvider, CancellationToken, ChatRequest, ProviderHealth, StreamChunk, StreamOutput,
};
use storage::{MeshRepository, SqliteRepository};
use tokio::{
    sync::{broadcast, Mutex},
    time::timeout,
};
use uuid::Uuid;

pub const A: AgentId = AgentId(Uuid::from_u128(10));
pub const B: AgentId = AgentId(Uuid::from_u128(11));
pub const C: AgentId = AgentId(Uuid::from_u128(12));
pub const LIMIT: Duration = Duration::from_secs(6);

pub struct Call {
    pub history: Vec<(String, String)>,
    pub agent: AgentId,
    pub thread: Option<String>,
    pub prompt: String,
    pub model: Option<ModelId>,
    pub system: Option<String>,
}

#[derive(Default)]
pub struct Probe {
    pub tool_outputs: Mutex<Vec<serde_json::Value>>,
    pub calls: Mutex<Vec<Call>>,
    pub logins: AtomicUsize,
}

pub struct Factory(pub Arc<Probe>);

impl ProviderFactory for Factory {
    fn resolve(&self, agent: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        Ok(Arc::new(Mock {
            id: agent.id,
            kind: agent.provider_kind,
            channel: agent.auth_mode.channel(),
            probe: Arc::clone(&self.0),
        }))
    }
}

struct Mock {
    id: AgentId,
    kind: ProviderKind,
    channel: AuthChannel,
    probe: Arc<Probe>,
}

#[async_trait]
impl AgentProvider for Mock {
    fn provider_kind(&self) -> ProviderKind {
        self.kind
    }
    fn auth_channel(&self) -> AuthChannel {
        self.channel
    }
    async fn health(&self) -> ProviderHealth {
        ProviderHealth::Ready
    }
    async fn logout(&self) -> AppResult<()> {
        Ok(())
    }
    async fn open_login_browser(&self) -> AppResult<()> {
        self.probe.logins.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        Ok(vec![ModelDescriptor {
            provider_kind: self.kind,
            auth_channel: self.channel,
            model_id: ModelId("model".into()),
            display_name: "Example".into(),
            tier_hint: None,
        }])
    }

    async fn stream_reply(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        if let Some(host) = &request.tools {
            let tools = host.tools();
            let tool = tools
                .first()
                .ok_or_else(|| AppError::Validation("empty tools".into()))?;
            if request.prompt == "auto" {
                assert_eq!(tools.len(), 1);
                assert_eq!(tool.name, "mesh_0_lookup");
                assert!(host
                    .call("mesh_0_blocked", serde_json::json!({}))
                    .await
                    .is_err());
            }
            let output = host
                .call(&tool.name, serde_json::json!({"query":"sample"}))
                .await?;
            self.probe.tool_outputs.lock().await.push(output);
        }
        let tx = request
            .events
            .ok_or_else(|| AppError::Provider("missing event stream".into()))?;
        let new_thread = request.external_thread_id.is_none();
        let thread = request
            .external_thread_id
            .as_deref()
            .map_or_else(|| Uuid::now_v7().to_string(), str::to_owned);
        let reply = if request
            .system_prompt
            .as_deref()
            .is_some_and(|s| s.starts_with("Summarize the quoted"))
        {
            assert!(
                request.history.is_empty()
                    && request.external_thread_id.is_none()
                    && request.tools.is_none()
            );
            if request.prompt.contains("offline fixture") {
                return Err(AppError::Provider("offline".into()));
            }
            if request.prompt.contains("invalid fixture") {
                "password=placeholder".into()
            } else {
                "Goal: test. Decisions: keep files.".into()
            }
        } else {
            if request.prompt.starts_with("Verification failed.") {
                if request.prompt.contains("JSON object") {
                    format!("```json\n{}\n```", serde_json::json!({"ok":true}))
                } else {
                    "## Findings\nDone".into()
                }
            } else {
                format!("{:?}({})", self.kind, request.prompt)
            }
        };
        let behavior = match request.prompt.as_str() {
            "pause" => "pause",
            "fail" => "fail",
            "burst" => "burst",
            _ => "normal",
        };
        self.probe.calls.lock().await.push(Call {
            history: request.history,
            agent: self.id,
            thread: request.external_thread_id,
            prompt: request.prompt,
            system: request.system_prompt,
            model: request.model,
        });
        if new_thread {
            tx.send(StreamChunk::ExternalThreadBound {
                external_thread_id: thread.to_owned(),
            })
            .await
            .map_err(|_| AppError::Cancelled)?;
        }
        let count = if behavior == "burst" { 128 } else { 1 };
        for index in 0..count {
            tx.send(StreamChunk::Delta {
                text: index.to_string(),
            })
            .await
            .map_err(|_| AppError::Cancelled)?;
        }
        match behavior {
            "pause" => {
                cancel.cancelled().await;
                return Err(AppError::Cancelled);
            }
            "fail" => return Err(AppError::Provider("sensitive details".into())),
            _ => {}
        }
        tx.send(StreamChunk::Done {
            full_text: "non-authoritative draft".into(),
        })
        .await
        .map_err(|_| AppError::Cancelled)?;
        Ok(StreamOutput {
            api_usage: None,
            full_text: reply,
            external_thread_id: Some(thread),
        })
    }
}

pub fn agent(id: AgentId, workspace_id: WorkspaceId, provider_kind: ProviderKind) -> AgentConfig {
    AgentConfig {
        verification_gate: None,
        fan_in_policy: Default::default(),
        id,
        workspace_id,
        provider_kind,
        name: format!("{provider_kind:?}"),
        auth_mode: match provider_kind {
            ProviderKind::Gemini | ProviderKind::ClaudeDesktop => AuthMode::Subscription {
                session: SessionState::Ready,
            },
            ProviderKind::ChatGpt => AuthMode::OAuth {
                account_key: id.to_string(),
                session: SessionState::Ready,
            },
            _ => AuthMode::LocalDesktop {
                endpoint: None,
                session: SessionState::Ready,
            },
        },
        node_target: NodeTarget::Local,
        selected_model: Some(ModelId("selected".into())),
        system_prompt: "instruction".into(),
        canvas_x: 0.0,
        canvas_y: 0.0,
        created_at: 100,
    }
}

pub struct Mesh {
    pub engine: MeshOrchestrator,
    pub project: WorkspaceId,
    pub other: WorkspaceId,
    pub chat: ChatId,
    pub probe: Arc<Probe>,
}

impl Mesh {
    pub async fn new() -> AppResult<Self> {
        let repo: Arc<dyn MeshRepository> =
            Arc::new(SqliteRepository::connect_and_migrate("sqlite::memory:").await?);
        let probe = Arc::new(Probe::default());
        let engine = MeshOrchestrator::new(repo, Arc::new(Factory(Arc::clone(&probe))));
        let project = engine.create_workspace("one").await?.id;
        let other = engine.create_workspace("two").await?.id;
        engine
            .create_agent(&agent(A, project, ProviderKind::Antigravity))
            .await?;
        engine
            .create_agent(&agent(B, project, ProviderKind::ChatGpt))
            .await?;
        engine
            .create_agent(&agent(C, other, ProviderKind::ClaudeDesktop))
            .await?;
        let chat = engine.create_chat(A, "initial").await?.id;
        Ok(Self {
            engine,
            project,
            other,
            chat,
            probe,
        })
    }

    pub async fn idle(&self) -> AppResult<()> {
        timeout(LIMIT, self.engine.wait_idle())
            .await
            .map_err(|_| AppError::Provider("engine did not drain".into()))
    }
    pub async fn send(&self, prompt: &str) -> AppResult<MessageId> {
        self.engine.send_user_message(self.chat, prompt).await?;
        self.idle().await?;
        self.engine
            .list_messages(self.chat)
            .await?
            .into_iter()
            .rev()
            .find(|m| m.role == MessageRole::Assistant)
            .map(|m| m.id)
            .ok_or_else(|| AppError::NotFound("assistant response".into()))
    }
}

pub async fn first_delta(
    rx: &mut broadcast::Receiver<OrchestratorEvent>,
    run: RunId,
) -> AppResult<()> {
    timeout(LIMIT, async {
        loop {
            let event = rx
                .recv()
                .await
                .map_err(|_| AppError::Provider("lost events".into()))?;
            if matches!(event, OrchestratorEvent::MessageDelta {run_id,..} if run_id == run) {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| AppError::Provider("missing live delta".into()))?
}
