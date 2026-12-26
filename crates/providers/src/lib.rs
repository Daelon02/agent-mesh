//! Agent Mesh desktop and subscription transports.

mod agy;
mod attachments;
pub mod chrome_cdp;
mod desktop;
pub mod oauth;
pub mod subscription;
mod tools;
#[cfg(feature = "live-mcp")]
pub use tools::Bridge as LiveBridge;
mod transport;
pub use tools::{ToolHost, ToolSpec, MAX_TOOL_ROUNDS};
pub mod usage;

use async_trait::async_trait;
use core_domain::{AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind};
use serde::{Deserialize, Serialize};
use std::{future::Future, time::Duration};
use tokio::sync::mpsc;
pub use tokio_util::sync::CancellationToken;
pub use transport::{
    AntigravityProvider, ChatGptChromeProvider, ClaudeDesktopProvider, ClaudeTransport,
};

#[derive(Serialize, Deserialize)]
pub struct ChatRequest {
    pub prompt: String,
    #[serde(skip)]
    pub tools: Option<std::sync::Arc<dyn ToolHost>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<attachments::ImageInput>,
    /// Completed turns and imported context for a new session.
    /// An empty side represents an unpaired message from an export.
    pub history: Vec<(String, String)>,
    pub system_prompt: Option<String>,
    pub model: Option<ModelId>,
    pub external_thread_id: Option<String>,
    /// Optional bounded live feed. Drain concurrently with stream_reply.
    #[serde(skip)]
    pub events: Option<mpsc::Sender<StreamChunk>>,
}

impl ChatRequest {
    fn append_history(&self, buf: &mut String) {
        use std::fmt::Write;
        if self.external_thread_id.is_some() {
            return;
        }
        for (question, answer) in &self.history {
            if !question.is_empty() {
                let _ = writeln!(buf, "User: {question}");
            }
            if !answer.is_empty() {
                let _ = writeln!(buf, "Assistant: {answer}");
            }
        }
    }
    fn combined_prompt(&self) -> String {
        let mut buf = String::new();
        if let Some(system) = self
            .system_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            buf.push_str(system);
            buf.push_str("\n\n");
        }
        self.append_history(&mut buf);
        buf.push_str(&self.prompt);
        buf
    }
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            tools: None,
            images: Vec::new(),
            history: Vec::new(),
            system_prompt: None,
            model: None,
            external_thread_id: None,
            events: None,
        }
    }

    fn validate(&self) -> AppResult<()> {
        if self.prompt.trim().is_empty()
            || self.model.as_ref().is_some_and(|m| m.0.trim().is_empty())
        {
            return Err(AppError::Validation("empty prompt or model".into()));
        }
        if let Some(id) = &self.external_thread_id {
            validate_thread(id)?;
        }
        Ok(())
    }

    async fn progress(&self, stage: ReplyStage) -> AppResult<()> {
        self.emit(StreamChunk::Progress { stage }).await
    }

    async fn emit(&self, event: StreamChunk) -> AppResult<()> {
        if let Some(tx) = &self.events {
            tx.send(event).await.map_err(|_| AppError::Cancelled)?;
        }
        Ok(())
    }
}

fn validate_thread(id: &str) -> AppResult<()> {
    if id.is_empty()
        || id.len() > 512
        || matches!(id, "." | "..")
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
    {
        return Err(AppError::Validation("invalid thread identifier".into()));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamChunk {
    Progress { stage: ReplyStage },
    Delta { text: String },
    ExternalThreadBound { external_thread_id: String },
    Done { full_text: String },
}

/// Only coarse activity labels cross the boundary. Never relay thought or tool payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyStage {
    Preparing,
    Connecting,
    CheckingAccount,
    OpeningSession,
    Waiting,
    Queued,
    Thinking,
    Searching,
    Compacting,
    Writing,
    Saving,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOutput {
    /// Local billing metadata only. Never accept charges from desktop bridges.
    #[serde(skip)]
    pub api_usage: Option<core_domain::ApiUsage>,
    pub full_text: String,
    pub external_thread_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProviderHealth {
    Ready,
    AwaitingManualLogin,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginStage {
    CheckingClient,
    Downloading,
    DownloadPercent(u8),
    Verifying,
    Browser,
    CheckingAccount,
    LoadingModels,
}
pub type LoginProgress<'a> = dyn Fn(LoginStage) + Send + Sync + 'a;

#[async_trait]
pub trait AgentProvider: Send + Sync {
    fn provider_kind(&self) -> ProviderKind;
    fn auth_channel(&self) -> AuthChannel;
    fn supports_images(&self) -> bool {
        matches!(
            self.auth_channel(),
            AuthChannel::ApiKey
                | AuthChannel::OAuth
                | AuthChannel::Subscription
                | AuthChannel::WebSubscription
        )
    }
    async fn usage(&self) -> AppResult<usage::Usage> {
        Ok(usage::Usage::default())
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>>;
    async fn stream_reply(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput>;
    async fn health(&self) -> ProviderHealth;
    async fn logout(&self) -> AppResult<()> {
        Err(AppError::Auth("This provider does not use OAuth".into()))
    }
    async fn login_with_progress(&self, report: &LoginProgress<'_>) -> AppResult<()> {
        report(LoginStage::Browser);
        self.open_login_browser().await
    }
    async fn open_login_browser(&self) -> AppResult<()> {
        Err(AppError::Auth("this transport uses desktop login".into()))
    }
}

fn failure(message: &str) -> AppError {
    AppError::Provider(message.into())
}

fn http_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .read_timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| failure("cannot initialize local HTTP client"))
}

pub async fn cancellable<T>(
    cancel: &CancellationToken,
    work: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(AppError::Cancelled),
        result = work => result,
    }
}

impl StreamOutput {
    fn start(request: &ChatRequest) -> Self {
        Self {
            api_usage: None,
            full_text: String::new(),
            external_thread_id: request.external_thread_id.to_owned(),
        }
    }

    async fn bind(&mut self, request: &ChatRequest, id: String) -> AppResult<()> {
        validate_thread(&id)?;
        match self.external_thread_id.as_deref() {
            Some(old) if old != id => Err(failure("unexpected thread change")),
            Some(_) => Ok(()),
            None => {
                self.external_thread_id = Some(id.to_owned());
                request
                    .emit(StreamChunk::ExternalThreadBound {
                        external_thread_id: id,
                    })
                    .await
            }
        }
    }

    async fn delta(&mut self, request: &ChatRequest, text: String) -> AppResult<()> {
        self.full_text.push_str(&text);
        request.emit(StreamChunk::Delta { text }).await
    }

    async fn finish(self, request: &ChatRequest) -> AppResult<Self> {
        if self.full_text.is_empty() {
            return Err(failure("empty provider reply"));
        }
        if request.events.is_some() {
            request
                .emit(StreamChunk::Done {
                    full_text: self.full_text.to_owned(),
                })
                .await?;
        }
        Ok(self)
    }
}
