//! Standalone, explicitly billed API transports. A session holds one
//! immutable endpoint/header pair. It cannot refresh or switch accounts.
mod billing;
use async_trait::async_trait;
use core_domain::{
    ApiServiceConfig, ApiVendor, AppError, AppResult, AuthChannel, ModelDescriptor, ProviderKind,
};
use providers::{
    cancellable,
    oauth::{WireProtocol, WireTransport},
    AgentProvider, CancellationToken, ChatRequest, ProviderHealth, StreamOutput,
};
use reqwest::{
    header::{HeaderName, HeaderValue, AUTHORIZATION},
    Client, Response, StatusCode, Url,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use storage::SecretStore;
use zeroize::Zeroizing;

const CONNECT: Duration = Duration::from_secs(12);
const READ: Duration = Duration::from_secs(120);
const CATALOG: Duration = Duration::from_secs(30);
fn failure() -> AppError {
    AppError::Provider("API request failed".into())
}
fn auth() -> AppError {
    AppError::Auth("Check the API key and permissions in API Services".into())
}

struct Session {
    client: Client,
    root: Url,
    header: HeaderName,
    credential: HeaderValue,
    vendor: ApiVendor,
}
pub fn validate_key(key: &str) -> AppResult<()> {
    if key.is_empty() || key.len() > 4096 || !key.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(AppError::Validation("Invalid API key".into()));
    }
    Ok(())
}

pub async fn connect(
    service: &ApiServiceConfig,
    secrets: Arc<dyn SecretStore>,
) -> AppResult<Arc<dyn AgentProvider>> {
    let session = Session::open(service, secrets).await?;
    Ok(match service.vendor {
        ApiVendor::OpenAi => Arc::new(OpenAiProvider(session)),
        ApiVendor::Gemini => Arc::new(GeminiProvider(session)),
        ApiVendor::Anthropic => Arc::new(AnthropicProvider(session)),
    })
}

/// Embedding calls reuse the validated root, secret loading and TLS policy of chat.
pub struct EmbeddingSession(Session);
impl EmbeddingSession {
    pub async fn open(
        service: &ApiServiceConfig,
        secrets: Arc<dyn SecretStore>,
    ) -> AppResult<Self> {
        if service.vendor == ApiVendor::Anthropic {
            return Err(AppError::Validation(
                "Unsupported embedding provider".into(),
            ));
        }
        Ok(Self(Session::open(service, secrets).await?))
    }
    pub fn check_text(&self, value: &str) -> AppResult<()> {
        self.0
            .check_reply(value)
            .map_err(|_| AppError::Validation("Remove credentials before indexing".into()))
    }

    pub async fn batch(&self, model: &str, texts: &[String]) -> AppResult<Value> {
        self.check_text(model)?;
        for text in texts {
            self.check_text(text)?;
        }
        use serde_json::json;
        core_domain::validate_embedding_model(model)?;
        let (path, body) = match self.0.vendor {
            ApiVendor::OpenAi => ("embeddings".into(), json!({"model":model,"input":texts})),
            ApiVendor::Gemini => (
                format!("models/{model}:batchEmbedContents"),
                json!({"requests":texts.iter().map(|s|json!({"model":format!("models/{model}"),"content":{"parts":[{"text":s}]}})).collect::<Vec<_>>()}),
            ),
            _ => return Err(failure()),
        };
        let url = self.0.endpoint(&path)?;
        self.0.check_reply(url.as_str())?;
        let mut response = self
            .0
            .client
            .post(url)
            .header(self.0.header.clone(), self.0.credential.clone())
            .json(&body)
            .timeout(READ)
            .send()
            .await
            .map_err(|_| failure())?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Err(auth());
        }
        if !response.status().is_success() {
            return Err(failure());
        }
        let mut buf = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
            if buf.len() + chunk.len() > 16 * 1024 * 1024 {
                return Err(failure());
            }
            buf.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&buf).map_err(|_| failure())
    }
}

impl Session {
    async fn open(service: &ApiServiceConfig, secrets: Arc<dyn SecretStore>) -> AppResult<Self> {
        service.validate()?;
        let (default, version, header) = match service.vendor {
            ApiVendor::OpenAi => (env!("AGENT_MESH_OPENAI_API_ROOT"), "v1", AUTHORIZATION),
            ApiVendor::Gemini => (
                env!("AGENT_MESH_GEMINI_API_ROOT"),
                "v1beta",
                HeaderName::from_static("x-goog-api-key"),
            ),
            ApiVendor::Anthropic => (
                env!("AGENT_MESH_ANTHROPIC_API_ROOT"),
                "v1",
                HeaderName::from_static("x-api-key"),
            ),
        };
        let base = service.base_url.as_deref().unwrap_or(default);
        let mut root = core_domain::validate_mcp_url(base)?;
        let prefix = root.path().trim_end_matches('/');
        let path = if prefix.ends_with(&format!("/{version}")) {
            format!("{prefix}/")
        } else {
            format!("{prefix}/{version}/")
        };
        root.set_path(&path);
        let client = Client::builder()
            .use_rustls_tls()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT)
            .read_timeout(READ)
            .build()
            .map_err(|_| failure())?;
        let name = service.secret_key();
        let bearer = header == AUTHORIZATION;
        let credential = tokio::task::spawn_blocking(move || {
            let key = Zeroizing::new(secrets.get_secret(&name).map_err(|e| match e {
                AppError::NotFound(_) => auth(),
                _ => AppError::SecretStore("Cannot read API key".into()),
            })?);
            validate_key(&key)?;
            let raw = if bearer {
                Zeroizing::new(format!("Bearer {}", key.as_str()))
            } else {
                key
            };
            let mut value = HeaderValue::from_str(&raw).map_err(|_| auth())?;
            value.set_sensitive(true);
            Ok::<_, AppError>(value)
        })
        .await
        .map_err(|_| failure())??;
        let session = Session {
            client,
            root,
            header,
            credential,
            vendor: service.vendor,
        };
        Ok(session)
    }
}

#[async_trait]
impl WireTransport for Session {
    fn measure(&self, model: &str, usage: &Value) -> Option<core_domain::ApiUsage> {
        Some(billing::measure(self.vendor, model, usage))
    }
    fn endpoint(&self, path: &str) -> AppResult<Url> {
        self.root.join(path).map_err(|_| failure())
    }
    // A custom endpoint may reflect request headers. Never commit such a
    // response as a chat message or reuse it as a model ID / page cursor.
    fn check_reply(&self, value: &str) -> AppResult<()> {
        let raw = self.credential.to_str().map_err(|_| failure())?;
        if value.contains(raw.strip_prefix("Bearer ").unwrap_or(raw)) {
            return Err(failure());
        }
        Ok(())
    }
    fn safe_metadata(&self, value: &str) -> bool {
        !value.contains(char::is_control)
            && self.check_reply(value).is_ok()
            && !core_domain::looks_secret(value)
    }
    async fn send_api(&self, url: Url, body: Option<&Value>) -> AppResult<Response> {
        if url.origin() != self.root.origin()
            || !url.path().starts_with(self.root.path())
            || !self.safe_metadata(url.path())
        {
            return Err(failure());
        }
        self.check_reply(url.as_str())?;
        let mut req = match body {
            None => self.client.get(url),
            Some(data) => self
                .client
                .post(url)
                .header("accept", "text/event-stream")
                .json(data),
        }
        .header(self.header.clone(), self.credential.clone());
        if self.vendor == ApiVendor::Anthropic {
            req = req.header("anthropic-version", "2023-06-01")
        }
        let response = req.send().await.map_err(|_| failure())?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(auth()),
            StatusCode::TOO_MANY_REQUESTS => Err(AppError::Provider(
                "API rate limit or quota exceeded".into(),
            )),
            status if status.is_success() => Ok(response),
            status => Err(AppError::Provider(format!(
                "API returned HTTP {}",
                status.as_u16()
            ))),
        }
    }
}
macro_rules! adapter {
    ($name:ident,$protocol:ident) => {
        pub struct $name(Session);
        #[async_trait]
        impl AgentProvider for $name {
            fn provider_kind(&self) -> ProviderKind {
                self.0.vendor.provider()
            }
            fn auth_channel(&self) -> AuthChannel {
                AuthChannel::ApiKey
            }
            async fn health(&self) -> ProviderHealth {
                match self.list_models().await {
                    Ok(_) => ProviderHealth::Ready,
                    Err(_) => ProviderHealth::Unavailable,
                }
            }
            async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
                tokio::time::timeout(
                    CATALOG,
                    self.0.models(
                        self.0.endpoint("models")?,
                        self.provider_kind(),
                        self.auth_channel(),
                    ),
                )
                .await
                .map_err(|_| failure())?
            }
            async fn stream_reply(
                &self,
                mut request: ChatRequest,
                cancel: CancellationToken,
            ) -> AppResult<StreamOutput> {
                request.external_thread_id = None;
                cancellable(&cancel, self.0.generate(WireProtocol::$protocol, &request)).await
            }
        }
    };
}
adapter!(OpenAiProvider, OpenAiResponses);
adapter!(GeminiProvider, GeminiGenerateContent);
adapter!(AnthropicProvider, AnthropicMessages);
