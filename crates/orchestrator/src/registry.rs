use std::{collections::HashMap, path::PathBuf, sync::Arc};

use core_domain::{AgentConfig, AgentId, AppError, AppResult, AuthMode, NodeTarget, ProviderKind};
use providers::{
    oauth::OAuthProvider, AgentProvider, AntigravityProvider, ChatGptChromeProvider,
    ClaudeDesktopProvider, ClaudeTransport,
};

#[async_trait::async_trait]
pub trait ProviderFactory: Send + Sync {
    fn secret_store(&self) -> Arc<dyn storage::SecretStore> {
        Arc::new(storage::InMemorySecretStore::default())
    }
    fn resolve(&self, agent: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>>;

    /// API profiles never fall back to a subscription or desktop transport.
    async fn resolve_api(
        &self,
        service: &core_domain::ApiServiceConfig,
        secrets: Arc<dyn storage::SecretStore>,
    ) -> AppResult<Arc<dyn AgentProvider>> {
        api_services::connect(service, secrets).await
    }
}

pub struct ProviderRegistry {
    checks: Arc<providers::subscription::SubscriptionChecks>,
    secrets: Arc<dyn storage::SecretStore>,
    app_data: PathBuf,
    cli: HashMap<AgentId, (PathBuf, PathBuf)>,
}

impl ProviderRegistry {
    pub fn new(app_data: impl Into<PathBuf>) -> Self {
        Self {
            checks: Arc::default(),
            secrets: Arc::new(storage::KeyringSecretStore),
            app_data: app_data.into(),
            cli: HashMap::new(),
        }
    }

    pub fn with_secret_store(mut self, secrets: Arc<dyn storage::SecretStore>) -> Self {
        self.secrets = secrets;
        self
    }

    /// Only the specified agent may run this executable in this project.
    pub fn with_antigravity_cli(
        mut self,
        agent: AgentId,
        executable: impl Into<PathBuf>,
        project: impl Into<PathBuf>,
    ) -> Self {
        self.cli.insert(agent, (executable.into(), project.into()));
        self
    }
}

impl ProviderFactory for ProviderRegistry {
    fn secret_store(&self) -> Arc<dyn storage::SecretStore> {
        self.secrets.clone()
    }
    fn resolve(&self, agent: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        if agent.node_target != NodeTarget::Local {
            return Err(AppError::Validation(
                "remote provider is not configured".into(),
            ));
        }
        match (agent.provider_kind, &agent.auth_mode) {
            (_, AuthMode::ApiKey { .. }) => {
                Err(AppError::Validation("Select an API service".into()))
            }
            (
                kind @ (ProviderKind::Gemini | ProviderKind::ClaudeDesktop),
                AuthMode::Subscription { .. },
            ) => Ok(Arc::new(
                providers::subscription::SubscriptionProvider::new(&self.app_data, agent.id, kind)?
                    .with_checks(self.checks.clone()),
            )),
            (kind @ ProviderKind::ChatGpt, AuthMode::OAuth { account_key, .. }) => Ok(Arc::new(
                OAuthProvider::new(&self.app_data, kind, account_key, self.secrets.clone())?,
            )),
            (ProviderKind::Gemini | ProviderKind::ClaudeDesktop, AuthMode::OAuth { .. }) => {
                Err(AppError::Auth(
                    "Use Login to connect your subscription. API billing is disabled.".into(),
                ))
            }
            (ProviderKind::Antigravity, AuthMode::LocalDesktop { .. }) => {
                let provider = match self.cli.get(&agent.id) {
                    Some((path, project)) => AntigravityProvider::from_cli(path, project)?,
                    None => AntigravityProvider::new(&agent.auth_mode)?,
                };
                Ok(Arc::new(provider))
            }
            (ProviderKind::ChatGpt, AuthMode::WebSubscription { profile_name, .. }) => Ok(
                Arc::new(ChatGptChromeProvider::new(&self.app_data, profile_name)?),
            ),
            (ProviderKind::ClaudeDesktop, auth) => {
                let transport = match auth {
                    AuthMode::LocalDesktop {
                        endpoint: Some(url),
                        ..
                    } => ClaudeTransport::LocalDesktop {
                        endpoint: url.to_owned(),
                    },
                    AuthMode::WebSubscription { profile_name, .. } => ClaudeTransport::Chrome {
                        app_data: self.app_data.to_owned(),
                        profile_name: profile_name.to_owned(),
                    },
                    _ => {
                        return Err(AppError::Validation(
                            "Claude requires a local bridge URL or a Chrome profile".into(),
                        ))
                    }
                };
                Ok(Arc::new(ClaudeDesktopProvider::new(transport)?))
            }
            _ => Err(AppError::Validation(
                "unsupported provider and authentication combination".into(),
            )),
        }
    }
}
