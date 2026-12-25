use crate::{
    cancellable, chrome_cdp::WebSession, desktop::Desktop, AgentProvider, CancellationToken,
    ChatRequest, ProviderHealth, StreamOutput,
};
use async_trait::async_trait;
use core_domain::{AppError, AppResult, AuthChannel, AuthMode, ModelDescriptor, ProviderKind};
use std::{
    env,
    path::{Path, PathBuf},
};

pub struct AntigravityProvider(Backend);
pub struct ChatGptChromeProvider(Backend);
pub struct ClaudeDesktopProvider(Backend);

pub enum ClaudeTransport {
    LocalDesktop {
        endpoint: String,
    },
    Chrome {
        app_data: PathBuf,
        profile_name: String,
    },
}

impl AntigravityProvider {
    pub fn new(auth: &AuthMode) -> AppResult<Self> {
        const ENV: &str = "AGENT_MESH_ANTIGRAVITY_URL";
        match auth {
            AuthMode::LocalDesktop {
                endpoint: Some(url),
                ..
            } => Self::from_endpoint(url),
            AuthMode::LocalDesktop { endpoint: None, .. } => {
                let url =
                    env::var(ENV).map_err(|_| AppError::Validation(format!("missing {ENV}")))?;
                Self::from_endpoint(&url)
            }
            _ => Err(AppError::Auth("Antigravity requires LocalDesktop".into())),
        }
    }

    pub fn from_endpoint(endpoint: &str) -> AppResult<Self> {
        Ok(Self(Backend::Local(Desktop::new(endpoint)?)))
    }

    /// Explicit opt-in to a user-selected agy executable and project directory.
    pub fn from_cli(executable: &Path, project: &Path) -> AppResult<Self> {
        Ok(Self(Backend::Agy(crate::agy::Cli::new(
            executable, project,
        )?)))
    }
}

impl ChatGptChromeProvider {
    pub fn new(app_data: &Path, profile_name: &str) -> AppResult<Self> {
        Ok(Self(Backend::Chrome(WebSession::new(
            app_data,
            ProviderKind::ChatGpt,
            profile_name,
        )?)))
    }
}

enum Backend {
    Local(Desktop),
    Chrome(WebSession),
    Agy(crate::agy::Cli),
}

impl ClaudeDesktopProvider {
    pub fn new(transport: ClaudeTransport) -> AppResult<Self> {
        Ok(Self(match transport {
            ClaudeTransport::LocalDesktop { endpoint } => Backend::Local(Desktop::new(&endpoint)?),
            ClaudeTransport::Chrome {
                app_data,
                profile_name,
            } => Backend::Chrome(WebSession::new(
                &app_data,
                ProviderKind::ClaudeDesktop,
                &profile_name,
            )?),
        }))
    }
}

trait Routed: Send + Sync {
    const KIND: ProviderKind;
    fn route(&self) -> &Backend;
}

impl Routed for AntigravityProvider {
    const KIND: ProviderKind = ProviderKind::Antigravity;
    fn route(&self) -> &Backend {
        &self.0
    }
}

impl Routed for ChatGptChromeProvider {
    const KIND: ProviderKind = ProviderKind::ChatGpt;
    fn route(&self) -> &Backend {
        &self.0
    }
}

impl Routed for ClaudeDesktopProvider {
    const KIND: ProviderKind = ProviderKind::ClaudeDesktop;
    fn route(&self) -> &Backend {
        &self.0
    }
}

#[async_trait]
impl<T: Routed> AgentProvider for T {
    fn provider_kind(&self) -> ProviderKind {
        T::KIND
    }

    fn auth_channel(&self) -> AuthChannel {
        match self.route() {
            Backend::Local(_) | Backend::Agy(_) => AuthChannel::LocalDesktop,
            Backend::Chrome(_) => AuthChannel::WebSubscription,
        }
    }

    async fn usage(&self) -> AppResult<crate::usage::Usage> {
        match self.route() {
            Backend::Local(local) => local.usage().await,
            Backend::Agy(cli) => cli.usage().await,
            Backend::Chrome(_) => Ok(crate::usage::Usage::default()),
        }
    }

    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        match self.route() {
            Backend::Local(local) => local.models(T::KIND).await,
            Backend::Chrome(web) => web.models().await,
            Backend::Agy(cli) => cli.models().await,
        }
    }

    async fn stream_reply(
        &self,
        mut request: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        request.validate()?;
        if !request.images.is_empty() && !self.supports_images() {
            return Err(AppError::Validation(
                "This desktop bridge supports text documents only.".into(),
            ));
        }
        // Legacy bridges and browser transports accept a single text prompt.
        if request.external_thread_id.is_none() && !request.history.is_empty() {
            let mut transcript = String::from("Conversation history (prior messages):\n");
            request.append_history(&mut transcript);
            transcript.push_str("User: ");
            transcript.push_str(&request.prompt);
            request.prompt = transcript;
            request.history.clear();
        }
        let result = match self.route() {
            Backend::Local(local) => cancellable(&cancel, local.reply(&request)).await,
            Backend::Chrome(web) => web.reply(&request, &cancel).await,
            Backend::Agy(cli) if request.tools.is_some() => cli.with_tools(&request, &cancel).await,
            Backend::Agy(cli) => cancellable(&cancel, cli.reply(&request)).await,
        };
        match &result {
            Err(AppError::Cancelled) => tracing::info!("Generation cancelled"),
            Err(_) => tracing::warn!("Provider generation failed"),
            Ok(_) => tracing::info!("Provider generation completed"),
        }
        result
    }

    async fn health(&self) -> ProviderHealth {
        let status = match self.route() {
            Backend::Chrome(web) => web.probe().await,
            _ => self.list_models().await.map(|_| ()),
        };
        match status {
            Ok(()) => ProviderHealth::Ready,
            Err(AppError::Auth(_)) => ProviderHealth::AwaitingManualLogin,
            Err(_) => ProviderHealth::Unavailable,
        }
    }

    async fn open_login_browser(&self) -> AppResult<()> {
        match self.route() {
            Backend::Chrome(web) => web.open_login_browser().await,
            _ => Err(AppError::Auth(
                "sign in using the desktop application".into(),
            )),
        }
    }
}
