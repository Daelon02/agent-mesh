//! Public OAuth clients. All network endpoints come from the operator's local configuration.
mod callback;
mod config;
mod flow;
#[cfg(test)]
mod tests;
mod tools;
mod wire;

use crate::{
    cancellable, failure, AgentProvider, CancellationToken, ChatRequest, ProviderHealth,
    StreamOutput,
};
pub use config::{
    config_path, configured, ensure_config, google_client_needed, save_google_client,
    validate_google_client, ProviderConfig, WireProtocol,
};
use core_domain::{AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind};
pub use flow::{OAuthFlow, OAuthTokens};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::Value;
use std::{collections::HashSet, path::Path, sync::Arc};
use storage::SecretStore;

pub(crate) async fn open_usage_page(target: &str) -> AppResult<()> {
    callback::browser(config::endpoint(target)?).await
}

fn auth(message: &str) -> AppError {
    AppError::Auth(message.to_owned())
}
pub fn validate_account_key(key: &str) -> AppResult<()> {
    if key.is_empty()
        || key.len() > 128
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
    {
        return Err(AppError::Validation("Invalid OAuth account key".into()));
    }
    Ok(())
}

async fn json_body(mut response: Response) -> AppResult<Value> {
    if !response.status().is_success() {
        return Err(failure("Unexpected HTTP response"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("Cannot read JSON response"))?
    {
        if body.len() + chunk.len() > 8 * 1024 * 1024 {
            return Err(failure("JSON response too large"));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| failure("Invalid JSON response"))
}

pub struct OAuthProvider {
    flow: OAuthFlow,
}

impl OAuthProvider {
    pub fn new(
        root: &Path,
        kind: ProviderKind,
        account_key: &str,
        store: Arc<dyn SecretStore>,
    ) -> AppResult<Self> {
        Ok(Self {
            flow: OAuthFlow::new(root, kind, account_key, store)?,
        })
    }
    async fn send(
        &self,
        cfg: &ProviderConfig,
        request: impl Fn() -> RequestBuilder,
    ) -> AppResult<Response> {
        let mut token = self.flow.access(cfg, None).await?;
        for attempt in 0..=1 {
            let mut req = request().bearer_auth(&token);
            if cfg.protocol == WireProtocol::AnthropicMessages {
                req = req.header("anthropic-version", "2023-06-01");
            }
            let response = req
                .send()
                .await
                .map_err(|_| failure("OAuth API unavailable"))?;
            match response.status() {
                StatusCode::UNAUTHORIZED if attempt == 0 => {
                    token = self.flow.access(cfg, Some(&token)).await?
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    return Err(auth("API access denied. Check account permissions."))
                }
                s if s.is_success() => return Ok(response),
                s => return Err(failure(&format!("API returned HTTP {}", s.as_u16()))),
            }
        }
        Err(auth("Authorization failed"))
    }
    async fn stream(&self, req: ChatRequest) -> AppResult<StreamOutput> {
        req.validate()?;
        let cfg = self.flow.config().await?;
        let (url, mut body) = wire::payload(&cfg, &req)?;
        tools::declare(cfg.protocol, &req, &mut body);
        for round in 0..=crate::MAX_TOOL_ROUNDS {
            let response = self
                .send(&cfg, || {
                    self.flow
                        .client
                        .post(url.clone())
                        .header("accept", "text/event-stream")
                        .json(&body)
                })
                .await?;
            let mut calls = tools::Calls::default();
            let output = wire::read(cfg.protocol, &req, response, &mut calls).await?;
            if !calls.pending(cfg.protocol) {
                return output.finish(&req).await;
            }
            let host = req
                .tools
                .as_deref()
                .ok_or_else(|| failure("Unexpected tool request"))?;
            calls.append(cfg.protocol, host, &mut body, round).await?;
        }
        Err(failure("MCP tool round limit reached"))
    }
}

#[async_trait::async_trait]
impl AgentProvider for OAuthProvider {
    fn provider_kind(&self) -> ProviderKind {
        self.flow.kind
    }
    fn auth_channel(&self) -> AuthChannel {
        AuthChannel::OAuth
    }
    async fn open_login_browser(&self) -> AppResult<()> {
        self.flow.login().await
    }
    async fn logout(&self) -> AppResult<()> {
        self.flow.logout().await
    }
    async fn health(&self) -> ProviderHealth {
        let Ok(cfg) = self.flow.config().await else {
            return ProviderHealth::Unavailable;
        };
        match self.flow.access(&cfg, None).await {
            Ok(_) => ProviderHealth::Ready,
            Err(AppError::Auth(_)) => ProviderHealth::AwaitingManualLogin,
            _ => ProviderHealth::Unavailable,
        }
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        let cfg = self.flow.config().await?;
        let base = cfg.api(&cfg.models_path)?;
        let mut models = vec![];
        let mut seen = HashSet::new();
        let mut url = base.clone();
        let mut pages = HashSet::new();
        loop {
            if pages.len() >= 100 || !pages.insert(url.clone()) {
                return Err(failure("Invalid model pagination"));
            }
            let page = json_body(
                self.send(&cfg, || self.flow.client.get(url.clone()))
                    .await?,
            )
            .await?;
            let items = page["data"]
                .as_array()
                .or_else(|| page["models"].as_array())
                .ok_or_else(|| failure("Invalid model catalog"))?;
            for item in items {
                if item["visibility"].as_str().is_some_and(|v| v != "list")
                    || item["supportedGenerationMethods"]
                        .as_array()
                        .is_some_and(|methods| !methods.iter().any(|m| m == "generateContent"))
                {
                    continue;
                }
                let Some(id) = item["slug"]
                    .as_str()
                    .or_else(|| item["id"].as_str())
                    .or_else(|| item["name"].as_str())
                else {
                    continue;
                };
                let id = id.strip_prefix("models/").unwrap_or(id);
                if id.is_empty() || !seen.insert(id.to_owned()) {
                    continue;
                }
                let display = item["display_name"]
                    .as_str()
                    .or_else(|| item["displayName"].as_str())
                    .unwrap_or(id);
                models.push(ModelDescriptor {
                    provider_kind: self.provider_kind(),
                    auth_channel: AuthChannel::OAuth,
                    model_id: ModelId(id.into()),
                    display_name: display.into(),
                    tier_hint: None,
                });
            }
            url = base.clone();
            if let Some(next) = page["nextPageToken"].as_str().filter(|v| !v.is_empty()) {
                url.query_pairs_mut().append_pair("pageToken", next);
            } else if page["has_more"] == true {
                let id = page["last_id"]
                    .as_str()
                    .ok_or_else(|| failure("Missing model cursor"))?;
                url.query_pairs_mut().append_pair("after_id", id);
            } else {
                break;
            }
        }
        Ok(models)
    }
    async fn stream_reply(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        cancellable(&cancel, self.stream(req)).await
    }
}
