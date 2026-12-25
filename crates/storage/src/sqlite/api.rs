use super::{changed, db, encode, tag, SqliteRepository};
use async_trait::async_trait;
use core_domain::{
    ApiServiceConfig, ApiServiceId, AppError, AppResult, AuthChannel, ModelDescriptor, NodeTarget,
};

#[async_trait]
pub trait ApiServiceRepository: Send + Sync {
    async fn save_api_service(&self, service: &ApiServiceConfig) -> AppResult<()>;
    async fn get_api_service(&self, id: ApiServiceId) -> AppResult<ApiServiceConfig>;
    async fn list_api_services(&self) -> AppResult<Vec<ApiServiceConfig>>;
    async fn delete_api_service(&self, id: ApiServiceId) -> AppResult<()>;
    async fn cache_api_models(
        &self,
        service: &ApiServiceConfig,
        models: &[ModelDescriptor],
        at: i64,
    ) -> AppResult<()>;
    async fn api_models(&self, service: &ApiServiceConfig) -> AppResult<Vec<ModelDescriptor>>;
}

fn decode((id, json): (String, String)) -> AppResult<ApiServiceConfig> {
    let invalid = || AppError::Storage("Invalid API service record".into());
    let service: ApiServiceConfig = serde_json::from_str(&json).map_err(|_| invalid())?;
    if service.id.to_string() != id {
        return Err(invalid());
    }
    service.validate()?;
    Ok(service)
}

#[async_trait]
impl ApiServiceRepository for SqliteRepository {
    async fn save_api_service(&self, service: &ApiServiceConfig) -> AppResult<()> {
        service.validate()?;
        sqlx::query(
            "INSERT INTO api_services(id,name,vendor,config_json) VALUES(?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET name=excluded.name,vendor=excluded.vendor,
             config_json=excluded.config_json",
        )
        .bind(service.id.to_string())
        .bind(&service.name)
        .bind(tag(service.vendor)?)
        .bind(encode(service)?)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }
    async fn get_api_service(&self, id: ApiServiceId) -> AppResult<ApiServiceConfig> {
        decode(
            sqlx::query_as("SELECT id,config_json FROM api_services WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
        )
    }
    async fn list_api_services(&self) -> AppResult<Vec<ApiServiceConfig>> {
        sqlx::query_as("SELECT id,config_json FROM api_services ORDER BY name,id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .into_iter()
            .map(decode)
            .collect()
    }
    async fn delete_api_service(&self, id: ApiServiceId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM api_services WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "API service",
        )
    }
    async fn cache_api_models(
        &self,
        service: &ApiServiceConfig,
        models: &[ModelDescriptor],
        at: i64,
    ) -> AppResult<()> {
        self.save_catalog(
            service.vendor.provider(),
            AuthChannel::ApiKey,
            Some(&service.secret_key()),
            NodeTarget::Local,
            models,
            at,
        )
        .await
    }
    async fn api_models(&self, service: &ApiServiceConfig) -> AppResult<Vec<ModelDescriptor>> {
        self.read_catalog(
            service.vendor.provider(),
            AuthChannel::ApiKey,
            Some(&service.secret_key()),
            NodeTarget::Local,
        )
        .await
    }
}
