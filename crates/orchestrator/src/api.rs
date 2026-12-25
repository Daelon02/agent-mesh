use super::{now_ms, MeshOrchestrator, OrchestratorEvent};
use core_domain::{
    AgentConfig, ApiServiceConfig, ApiServiceId, AppError, AppResult, AuthMode, ModelDescriptor,
    NodeTarget,
};
use core_domain::{ApiSpending, ApiUsage, ChatId, MessageId};
use providers::AgentProvider;
use std::{collections::HashMap, sync::Arc};
use zeroize::Zeroizing;

#[derive(Clone, Debug)]
pub struct ApiServiceStatus {
    pub config: ApiServiceConfig,
    pub spending: ApiSpending,
    pub configured: bool,
    pub models: Vec<ModelDescriptor>,
}

fn keyring_error() -> AppError {
    AppError::SecretStore("Cannot access API key".into())
}

fn check_agent(a: &AgentConfig, cfg: &ApiServiceConfig) -> AppResult<()> {
    if a.node_target != NodeTarget::Local
        || a.provider_kind != cfg.vendor.provider()
        || !matches!(&a.auth_mode,AuthMode::ApiKey{secret_key_name} if *secret_key_name==cfg.secret_key())
    {
        return Err(AppError::Validation(
            "API service does not match agent".into(),
        ));
    }
    Ok(())
}

impl MeshOrchestrator {
    pub async fn chat_usage(&self, chat: ChatId) -> AppResult<HashMap<MessageId, ApiUsage>> {
        self.repo.chat_usage(chat).await
    }
    pub async fn api_spending(&self) -> AppResult<HashMap<ApiServiceId, ApiSpending>> {
        self.repo.api_spending().await
    }
    pub(super) async fn validate_api_agent(&self, a: &AgentConfig) -> AppResult<()> {
        if let AuthMode::ApiKey { secret_key_name } = &a.auth_mode {
            let id = ApiServiceId::from_key(secret_key_name)?;
            check_agent(a, &self.repo.get_api_service(id).await?)?;
        }
        Ok(())
    }
    pub async fn list_api_services(&self) -> AppResult<Vec<ApiServiceStatus>> {
        let _guard = self.api_versions.lock().await;
        let totals = self.api_spending().await?;
        let mut statuses = Vec::new();
        for config in self.repo.list_api_services().await? {
            let secrets = self.secrets.clone();
            let name = config.secret_key();
            let configured = tokio::task::spawn_blocking(move || match secrets.get_secret(&name) {
                Ok(key) => Ok(!Zeroizing::new(key).is_empty()),
                Err(AppError::NotFound(_)) => Ok(false),
                Err(_) => Err(keyring_error()),
            })
            .await
            .map_err(|_| keyring_error())??;
            let models = self.repo.api_models(&config).await?;
            statuses.push(ApiServiceStatus {
                spending: totals.get(&config.id).copied().unwrap_or_default(),
                config,
                configured,
                models,
            });
        }
        Ok(statuses)
    }
    async fn forget_api_key(&self, id: ApiServiceId) -> AppResult<()> {
        // An embedding index belongs to this specific destination. Do not
        // discard a working key before a restricted deletion, or silently
        // redirect subsequent document indexing to another endpoint.
        if self.repo.list_knowledge_bases().await?.iter().any(|c|matches!(c.embedding,core_domain::EmbeddingBackend::ApiService{service_id,..} if service_id==id)){
            return Err(AppError::Validation("Change the embedding profile of linked collections first".into()));
        }
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || match secrets.delete_secret(&id.secret_key()) {
            Ok(()) | Err(AppError::NotFound(_)) => Ok(()),
            Err(_) => Err(keyring_error()),
        })
        .await
        .map_err(|_| keyring_error())?
    }
    pub async fn save_api_service(&self, service: &ApiServiceConfig) -> AppResult<()> {
        service.validate()?;
        let mut versions = self.api_versions.lock().await;
        let id = service.id;
        let changed = match self.repo.get_api_service(id).await {
            Ok(old) => old.vendor != service.vendor || old.base_url != service.base_url,
            Err(AppError::NotFound(_)) => true,
            Err(e) => return Err(e),
        };
        if changed {
            // Fail closed on keyring error, before publishing any new destination.
            self.forget_api_key(id).await?;
            *versions.entry(id).or_default() += 1;
        }
        self.repo.save_api_service(service).await
    }
    pub async fn delete_api_service(&self, id: ApiServiceId) -> AppResult<()> {
        let mut versions = self.api_versions.lock().await;
        self.repo.get_api_service(id).await?;
        self.forget_api_key(id).await?;
        *versions.entry(id).or_default() += 1;
        self.repo.delete_api_service(id).await
    }
    pub async fn save_api_service_key(&self, id: ApiServiceId, key: &str) -> AppResult<()> {
        let service = self.repo.get_api_service(id).await?;
        self.set_api_key(&service, key).await
    }
    pub async fn set_api_key(&self, service: &ApiServiceConfig, key: &str) -> AppResult<()> {
        api_services::validate_key(key)?;
        if service.name.contains(key)
            || service
                .base_url
                .as_deref()
                .is_some_and(|url| url.contains(key))
        {
            return Err(AppError::Validation(
                "Invalid API service name or URL".into(),
            ));
        }
        let mut versions = self.api_versions.clone().lock_owned().await;
        let id = service.id;
        if self.repo.get_api_service(id).await? != *service {
            return Err(changed());
        }
        let secret = Zeroizing::new(key.to_owned());
        let store = self.secrets.clone();
        self.repo.cache_api_models(service, &[], now_ms()?).await?;
        *versions.entry(id).or_default() += 1;
        tokio::task::spawn_blocking(move || {
            // Even a cancelled caller must not race a pending credential write.
            let _guard = versions;
            store
                .set_secret(&id.secret_key(), &secret)
                .map_err(|_| keyring_error())
        })
        .await
        .map_err(|_| keyring_error())?
    }
    pub(super) async fn api_provider(
        &self,
        id: ApiServiceId,
        agent: Option<&AgentConfig>,
    ) -> AppResult<(Arc<dyn AgentProvider>, ApiServiceConfig, u64)> {
        let versions = self.api_versions.lock().await;
        let service = self.repo.get_api_service(id).await?;
        if let Some(a) = agent {
            check_agent(a, &service)?;
        }
        // Snapshot the header under the same lock as the destination. Network
        // requests run after releasing the lock, including every tool round.
        let provider = self
            .factory
            .resolve_api(&service, self.secrets.clone())
            .await?;
        Ok((
            provider,
            service,
            versions.get(&id).copied().unwrap_or_default(),
        ))
    }
    pub async fn test_api_service(&self, id: ApiServiceId) -> AppResult<Vec<ModelDescriptor>> {
        self.fetch_api_models(id, None).await
    }
    pub(super) async fn fetch_api_models(
        &self,
        id: ApiServiceId,
        agent: Option<&AgentConfig>,
    ) -> AppResult<Vec<ModelDescriptor>> {
        let (provider, service, version) = self.api_provider(id, agent).await?;
        let models = provider.list_models().await?;
        let versions = self.api_versions.lock().await;
        if versions.get(&id).copied().unwrap_or_default() != version {
            return Err(changed());
        }
        self.repo
            .cache_api_models(&service, &models, now_ms()?)
            .await?;
        let shared: Arc<[ModelDescriptor]> = models.as_slice().into();
        for a in self
            .repo
            .list_all_agents()
            .await?
            .iter()
            .filter(|a| check_agent(a, &service).is_ok())
        {
            self.emit(OrchestratorEvent::ModelsUpdated {
                agent_id: a.id,
                models: shared.clone(),
            });
        }
        Ok(models)
    }
}
fn changed() -> AppError {
    AppError::Validation("API profile changed. Try again.".into())
}
