//! Local, vendor-owned sign-in. Never import credentials into Agent Mesh.
mod acp;
mod claude;
mod quotas;
pub(crate) use quotas::agy_usage;
pub use quotas::codex_usage;
mod install;
mod process;

use crate::{
    cancellable, failure, AgentProvider, CancellationToken, ChatRequest, LoginProgress, LoginStage,
    ProviderHealth, ReplyStage, StreamOutput,
};
use core_domain::{
    AgentId, AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind,
};
use process::Client;
use std::{path::Path, sync::Arc, time::Duration};
use tokio::time::timeout;

// One native account per CLI and OS user. The registry shares these checks
// across agents, including providers resolved afresh for each message.
#[derive(Default)]
pub struct SubscriptionChecks {
    google: tokio::sync::Mutex<bool>,
    claude: tokio::sync::Mutex<bool>,
    limits: tokio::sync::Mutex<Vec<crate::usage::ObservedLimit>>,
}

pub struct SubscriptionProvider {
    client: Client,
    checks: Arc<SubscriptionChecks>,
}

impl SubscriptionProvider {
    pub fn new(root: &Path, id: AgentId, kind: ProviderKind) -> AppResult<Self> {
        Ok(Self {
            client: Client::new(root, id, kind)?,
            checks: Arc::default(),
        })
    }

    pub fn with_checks(mut self, checks: Arc<SubscriptionChecks>) -> Self {
        self.checks = checks;
        self
    }
    fn verified(&self) -> &tokio::sync::Mutex<bool> {
        match self.client.kind {
            ProviderKind::Gemini => &self.checks.google,
            _ => &self.checks.claude,
        }
    }
    async fn verify(&self, verified: &mut bool) -> AppResult<()> {
        *verified = false;
        match self.client.kind {
            ProviderKind::Gemini => self.client.google_status().await?,
            _ => {
                self.client.claude_status().await?;
            }
        }
        *verified = true;
        Ok(())
    }
    async fn invalidate_on_auth_error<T>(&self, result: AppResult<T>) -> AppResult<T> {
        if matches!(result, Err(AppError::Auth(_))) {
            *self.verified().lock().await = false;
        }
        result
    }
    async fn ensure_verified(&self, request: Option<&ChatRequest>) -> AppResult<()> {
        let mut verified = self.verified().lock().await;
        if !*verified {
            if let Some(req) = request {
                req.progress(ReplyStage::CheckingAccount).await?;
            }
            self.verify(&mut verified).await?;
        }
        Ok(())
    }
}

fn auth(reason: &str) -> AppError {
    AppError::Auth(reason.into())
}

fn descriptor(kind: ProviderKind, id: &str, label: &str) -> ModelDescriptor {
    ModelDescriptor {
        provider_kind: kind,
        auth_channel: AuthChannel::Subscription,
        model_id: ModelId(id.into()),
        display_name: label.into(),
        tier_hint: None,
    }
}

// Seed the first CLI conversation with completed turns from a pre-upgrade chat.
// After binding, each vendor resumes its own thread without duplicating history.
fn prompt(req: &ChatRequest) -> String {
    use std::fmt::Write;
    let mut result = String::from(if req.tools.is_some() {
        "Use only the supplied mesh MCP tools when needed.\n"
    } else {
        "Reply to this chat using text only. Do not run tools or change files.\n"
    });
    if let Some(system) = &req.system_prompt {
        let _ = writeln!(result, "{system}");
    }
    req.append_history(&mut result);
    result.push_str("User: ");
    result.push_str(&req.prompt);
    result
}

#[async_trait::async_trait]
impl AgentProvider for SubscriptionProvider {
    fn provider_kind(&self) -> ProviderKind {
        self.client.kind
    }
    fn auth_channel(&self) -> AuthChannel {
        AuthChannel::Subscription
    }
    async fn open_login_browser(&self) -> AppResult<()> {
        self.login_with_progress(&|_| {}).await
    }
    async fn login_with_progress(&self, report: &LoginProgress<'_>) -> AppResult<()> {
        self.client.ensure_installed(report).await?;
        let mut verified = self.verified().lock().await;
        *verified = false;
        if self.client.kind == ProviderKind::ClaudeDesktop {
            self.checks.limits.lock().await.clear();
        }
        report(LoginStage::Browser);
        timeout(Duration::from_secs(240), async {
            if self.client.kind == ProviderKind::Gemini {
                self.client.google_login().await?;
            } else {
                self.client.claude_login().await?;
            }
            report(LoginStage::CheckingAccount);
            self.verify(&mut verified).await
        })
        .await
        .map_err(|_| auth("Browser login timed out. Try Login again."))?
    }
    async fn logout(&self) -> AppResult<()> {
        *self.verified().lock().await = false;
        if self.client.kind == ProviderKind::ClaudeDesktop {
            self.checks.limits.lock().await.clear();
        }
        // Disconnect this agent only. The OS account is shared with the official apps.
        Ok(())
    }
    async fn health(&self) -> ProviderHealth {
        let mut verified = self.verified().lock().await;
        match self.verify(&mut verified).await {
            Ok(()) => ProviderHealth::Ready,
            Err(AppError::Auth(_)) => ProviderHealth::AwaitingManualLogin,
            _ => ProviderHealth::Unavailable,
        }
    }
    async fn usage(&self) -> AppResult<crate::usage::Usage> {
        if self.client.kind == ProviderKind::Gemini {
            return agy_usage(self.client.agy().await?).await;
        }
        let mut report = self.client.claude_status().await?;
        if report.limits.is_empty() {
            report.limits = self
                .checks
                .limits
                .lock()
                .await
                .iter()
                .filter_map(|sample| sample.current())
                .collect();
        }
        Ok(report)
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        self.ensure_verified(None).await?;
        let result = timeout(Duration::from_secs(60), async {
            if self.client.kind == ProviderKind::Gemini {
                self.client.gemini_models().await
            } else {
                self.client.claude_models().await
            }
        })
        .await
        .map_err(|_| failure("Local model discovery timed out"))?;
        self.invalidate_on_auth_error(result).await
    }
    async fn stream_reply(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        req.validate()?;
        cancellable(&cancel, async {
            self.ensure_verified(Some(&req)).await?;
            req.progress(ReplyStage::OpeningSession).await
        })
        .await?;
        let result = if self.client.kind == ProviderKind::Gemini {
            self.client.gemini_reply(&req, &cancel).await
        } else {
            cancellable(&cancel, self.client.claude_reply(&req, &self.checks)).await
        };
        self.invalidate_on_auth_error(result).await
    }
}

pub async fn installed(root: &Path, kind: ProviderKind) -> bool {
    let Ok(managed) = process::managed_path(root, kind) else {
        return false;
    };
    matches!(process::discover(kind, &managed, None).await, Ok(Some(_)))
}
pub(crate) async fn agy_with_tools(
    exe: &Path,
    dir: &Path,
    req: &ChatRequest,
    cancel: &CancellationToken,
) -> AppResult<StreamOutput> {
    let client = Client {
        kind: ProviderKind::Gemini,
        dir: dir.to_owned(),
        binary: Some(exe.to_owned()),
        managed: exe.to_owned(),
    };
    client.gemini_reply(req, cancel).await
}
