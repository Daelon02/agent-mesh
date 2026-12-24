//! Agent Mesh desktop and subscription transports.

mod agy;
pub mod chrome_cdp;
mod desktop;
mod transport;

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
    pub system_prompt: Option<String>,
    pub model: Option<ModelId>,
    pub external_thread_id: Option<String>,
    /// Optional bounded live feed. Drain concurrently with stream_reply.
    #[serde(skip)]
    pub events: Option<mpsc::Sender<StreamChunk>>,
}

impl ChatRequest {
    fn combined_prompt(&self) -> String {
        match self
            .system_prompt
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            Some(system) => format!("{system}\n\n{}", self.prompt),
            None => self.prompt.to_owned(),
        }
    }
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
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
    Delta { text: String },
    ExternalThreadBound { external_thread_id: String },
    Done { full_text: String },
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamOutput {
    pub full_text: String,
    pub external_thread_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProviderHealth {
    Ready,
    AwaitingManualLogin,
    Unavailable,
}

#[async_trait]
pub trait AgentProvider: Send + Sync {
    fn provider_kind(&self) -> ProviderKind;
    fn auth_channel(&self) -> AuthChannel;
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>>;
    async fn stream_reply(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput>;
    async fn health(&self) -> ProviderHealth;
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

async fn cancellable<T>(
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
