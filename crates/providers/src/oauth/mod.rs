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
        OAuthSession(self, &cfg).generate(cfg.protocol, &req).await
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
        OAuthSession(self, &cfg)
            .models(base, self.provider_kind(), self.auth_channel())
            .await
    }
    async fn stream_reply(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        cancellable(&cancel, self.stream(req)).await
    }
}
use reqwest::Url;
struct OAuthSession<'a>(&'a OAuthProvider, &'a ProviderConfig);

#[async_trait::async_trait]
impl WireTransport for OAuthSession<'_> {
    fn endpoint(&self, path: &str) -> AppResult<Url> {
        self.1.api(path)
    }
    async fn send_api(&self, url: Url, body: Option<&Value>) -> AppResult<Response> {
        let client = &self.0.flow.client;
        self.0
            .send(self.1, || match body {
                None => client.get(url.clone()),
                Some(data) => client
                    .post(url.clone())
                    .header("accept", "text/event-stream")
                    .json(data),
            })
            .await
    }
}

/// Shared protocol framing only. Each transport owns its authentication,
/// destination, retry policy and credential lifetime.
#[async_trait::async_trait]
pub trait WireTransport: Send + Sync {
    fn endpoint(&self, path: &str) -> AppResult<Url>;
    fn measure(&self, _model: &str, _usage: &Value) -> Option<core_domain::ApiUsage> {
        None
    }
    fn check_reply(&self, _text: &str) -> AppResult<()> {
        Ok(())
    }
    fn safe_metadata(&self, value: &str) -> bool {
        !value.contains(char::is_control)
    }
    async fn send_api(&self, url: Url, body: Option<&Value>) -> AppResult<Response>;
    async fn models(
        &self,
        base: Url,
        kind: ProviderKind,
        channel: AuthChannel,
    ) -> AppResult<Vec<ModelDescriptor>> {
        let mut models = vec![];
        let mut seen = HashSet::new();
        let mut url = base.clone();
        let mut pages = HashSet::new();
        loop {
            if pages.len() >= 100 || !pages.insert(url.clone()) {
                return Err(failure("Invalid model pagination"));
            }
            let page = json_body(self.send_api(url.clone(), None).await?).await?;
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
                if id.len() > 512
                    || display.len() > 1024
                    || models.len() >= 10000
                    || !self.safe_metadata(id)
                    || !self.safe_metadata(display)
                {
                    return Err(failure("Invalid model metadata"));
                }
                models.push(ModelDescriptor {
                    provider_kind: kind,
                    auth_channel: channel,
                    model_id: ModelId(id.into()),
                    display_name: display.into(),
                    tier_hint: None,
                });
            }
            url = base.clone();
            if let Some(next) = page["nextPageToken"].as_str().filter(|v| !v.is_empty()) {
                if next.len() > 4096 || !self.safe_metadata(next) {
                    return Err(failure("Invalid cursor"));
                }
                url.query_pairs_mut().append_pair("pageToken", next);
            } else if page["has_more"] == true {
                let id = page["last_id"]
                    .as_str()
                    .ok_or_else(|| failure("Missing model cursor"))?;
                if id.len() > 512 || !self.safe_metadata(id) {
                    return Err(failure("Invalid cursor"));
                }
                url.query_pairs_mut().append_pair("after_id", id);
            } else {
                break;
            }
        }
        Ok(models)
    }

    async fn generate(&self, protocol: WireProtocol, req: &ChatRequest) -> AppResult<StreamOutput> {
        req.validate()?;
        let (url, mut body) = wire::payload(protocol, req, |path| self.endpoint(path))?;
        tools::declare(protocol, req, &mut body);
        let mut total: Option<core_domain::ApiUsage> = None;
        for round in 0..=crate::MAX_TOOL_ROUNDS {
            let response = self.send_api(url.clone(), Some(&body)).await?;
            let mut calls = tools::Calls::default();
            let mut usage = Value::Null;
            let mut output = wire::read(protocol, req, response, &mut calls, &mut usage).await?;
            if let Some(round) = req.model.as_ref().and_then(|m| self.measure(&m.0, &usage)) {
                total.get_or_insert_default().add_round(round);
            }
            self.check_reply(&output.full_text)?;
            if !calls.pending(protocol) {
                output.api_usage = total;
                return output.finish(req).await;
            }
            let host = req
                .tools
                .as_deref()
                .ok_or_else(|| failure("Unexpected tool request"))?;
            calls.append(protocol, host, &mut body, round).await?;
        }
        Err(failure("MCP tool round limit reached"))
    }
}
