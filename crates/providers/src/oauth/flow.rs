use super::{
    auth, callback,
    config::{self, ProviderConfig},
    json_body, AppError, AppResult, ProviderKind,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use storage::SecretStore;
use tokio::sync::Mutex;
use url::Url;

const EARLY_MS: i64 = 60_000;
type LockTable = std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>;
fn shared_lock(key: &str) -> AppResult<Arc<Mutex<()>>> {
    static LOCKS: OnceLock<LockTable> = OnceLock::new();
    let mut table = LOCKS
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| auth("Account lock unavailable"))?;
    table.retain(|_, v| v.strong_count() > 0);
    if let Some(lock) = table.get(key).and_then(Weak::upgrade) {
        return Ok(lock);
    }
    let lock = Arc::new(Mutex::new(()));
    table.insert(key.to_owned(), Arc::downgrade(&lock));
    Ok(lock)
}

#[derive(Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: i64,
    pub account_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(flatten)]
    tokens: OAuthTokens,
    client: String,
    binding: String,
}
#[derive(Deserialize)]
struct Reply {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    account_id: Option<String>,
    token_type: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
}

fn now() -> AppResult<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| auth("Invalid clock"))?
        .as_millis()
        .try_into()
        .map_err(|_| auth("Invalid clock"))
}

// Bind credentials to the registration and API. Editing the file must never
// send a previously saved token to a different issuer or resource server.
fn binding(cfg: &ProviderConfig) -> AppResult<String> {
    let params = (
        &cfg.client_id,
        &cfg.authorize_url,
        &cfg.token_url,
        &cfg.api_base_url,
        &cfg.audience,
        &cfg.oidc_issuer,
        &cfg.scopes,
        &cfg.extra_auth_params,
    );
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(
        serde_json::to_vec(&params).map_err(|_| auth("Invalid configuration"))?,
    )))
}

#[derive(Clone)]
pub struct OAuthFlow {
    pub(super) kind: ProviderKind,
    pub(super) client: Client,
    pub(super) path: PathBuf,
    key: String,
    store: Arc<dyn SecretStore>,
    lock: Arc<Mutex<()>>,
}
impl OAuthFlow {
    pub fn new(
        root: &Path,
        kind: ProviderKind,
        account_key: &str,
        store: Arc<dyn SecretStore>,
    ) -> AppResult<Self> {
        let name = match kind {
            ProviderKind::ChatGpt => "chatgpt",
            ProviderKind::Gemini => "gemini",
            ProviderKind::ClaudeDesktop => "claudedesktop",
            _ => return Err(auth("Unsupported OAuth provider")),
        };
        super::validate_account_key(account_key)?;
        let key = format!("oauth_{name}_{account_key}");
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!cfg!(test))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(90))
            .build()
            .map_err(|_| auth("Cannot create HTTPS client"))?;
        Ok(Self {
            kind,
            client,
            path: config::config_path(root),
            lock: shared_lock(&key)?,
            key,
            store,
        })
    }
    pub(super) async fn config(&self) -> AppResult<ProviderConfig> {
        config::load(&self.path, self.kind, self.store.clone()).await
    }

    async fn vault<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&dyn SecretStore, &str) -> AppResult<T> + Send + 'static,
    ) -> AppResult<T> {
        let store = self.store.clone();
        let name = self.key.clone();
        tokio::task::spawn_blocking(move || operation(store.as_ref(), &name))
            .await
            .map_err(|_| auth("Keyring worker unavailable"))?
    }
    async fn saved(&self, cfg: &ProviderConfig) -> AppResult<Option<Saved>> {
        let raw = match self.vault(|store, k| store.get_secret(k)).await {
            Ok(v) => v,
            Err(AppError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let value: Saved =
            serde_json::from_str(&raw).map_err(|_| auth("Invalid credential. Log in again."))?;
        if value.binding != binding(cfg)? {
            return Ok(None);
        }
        Ok(Some(value))
    }

    pub async fn logout(&self) -> AppResult<()> {
        let _guard = self.lock.lock().await;
        match self.vault(|s, k| s.delete_secret(k)).await {
            Err(AppError::NotFound(_)) => Ok(()),
            result => result,
        }
    }
    pub async fn login(&self) -> AppResult<()> {
        self.login_with(callback::browser).await
    }

    pub(super) async fn login_with<F: std::future::Future<Output = AppResult<()>>>(
        &self,
        open: impl FnOnce(Url) -> F,
    ) -> AppResult<()> {
        let _guard = self
            .lock
            .try_lock()
            .map_err(|_| auth("Account busy. Try again shortly."))?;
        let cfg = self.config().await?;
        let old = self.saved(&cfg).await?;
        let mut request = cfg.clone();
        let dynamic = cfg.extra_auth_params.contains_key("agent_name_hint");
        if dynamic {
            if !request.extra_auth_params.contains_key("ext_agent_host_id") {
                let mutex = shared_lock("oauth_host_id")?;
                let _host_guard = mutex.lock().await;
                let host = self
                    .vault(|store, _| {
                        const KEY: &str = "oauth_host_id";
                        match store.get_secret(KEY) {
                            Err(AppError::NotFound(_)) => {
                                let v = uuid::Uuid::new_v4().urn().to_string();
                                store.set_secret(KEY, &v)?;
                                Ok(v)
                            }
                            other => other,
                        }
                    })
                    .await?;
                request
                    .extra_auth_params
                    .insert("ext_agent_host_id".into(), host);
            }
            if let Some(saved) = &old {
                request.client_id = saved.client.clone();
                request.extra_auth_params.remove("agent_name_hint");
            }
        }
        let (grant, browser) = callback::authorize(&request, open).await?;
        let result = self.complete(&cfg, request.client_id, old, grant).await;
        callback::finish(browser, result.is_ok()).await;
        result
    }

    async fn complete(
        &self,
        cfg: &ProviderConfig,
        requested_client: String,
        old: Option<Saved>,
        grant: callback::Grant,
    ) -> AppResult<()> {
        let dynamic = cfg.extra_auth_params.contains_key("agent_name_hint");
        let client = match grant.issued_client {
            Some(id) if dynamic && old.is_none() && !id.is_empty() && id != cfg.client_id => id,
            Some(id) if id != requested_client => return Err(auth("Unexpected OAuth client")),
            _ if dynamic && old.is_none() => return Err(auth("Missing issued client ID")),
            _ => requested_client,
        };
        let form = vec![
            ("grant_type", "authorization_code"),
            ("code", &grant.code),
            ("redirect_uri", &grant.redirect),
            ("code_verifier", &grant.verifier),
        ];
        let mut reply = self.exchange(cfg, &client, form).await?;
        if let Some(issuer) = &cfg.oidc_issuer {
            let id = reply
                .id_token
                .as_deref()
                .ok_or_else(|| auth("Missing ID token"))?;
            reply.account_id = Some(self.identity(issuer, &client, &grant.nonce, id).await?);
        }
        if let (Some(previous), Some(next)) = (
            old.as_ref().and_then(|s| s.tokens.account_id.as_ref()),
            reply.account_id.as_ref(),
        ) {
            if previous != next {
                return Err(auth("Account mismatch. Log out first."));
            }
        }
        self.persist(cfg, client, reply, None).await?;
        tracing::info!("OAuth login completed");
        Ok(())
    }

    async fn identity(
        &self,
        issuer: &str,
        client: &str,
        nonce: &str,
        id: &str,
    ) -> AppResult<String> {
        use jsonwebtoken::{
            decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation,
        };
        #[derive(Deserialize)]
        struct Claims {
            sub: String,
            nonce: String,
        }
        let invalid = || auth("Invalid OAuth identity");
        let discovery = format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        );
        let metadata = json_body(
            self.client
                .get(discovery)
                .send()
                .await
                .map_err(|_| invalid())?,
        )
        .await?;
        if metadata["issuer"].as_str() != Some(issuer) {
            return Err(invalid());
        }
        let url = config::endpoint(metadata["jwks_uri"].as_str().ok_or_else(invalid)?)?;
        let keys: JwkSet = serde_json::from_value(
            json_body(self.client.get(url).send().await.map_err(|_| invalid())?).await?,
        )
        .map_err(|_| invalid())?;
        let kid = decode_header(id)
            .map_err(|_| invalid())?
            .kid
            .ok_or_else(invalid)?;
        let key =
            DecodingKey::from_jwk(keys.find(&kid).ok_or_else(invalid)?).map_err(|_| invalid())?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[issuer]);
        validation.set_audience(&[client]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = decode::<Claims>(id, &key, &validation)
            .map_err(|_| invalid())?
            .claims;
        if claims.nonce != nonce || claims.sub.is_empty() {
            return Err(invalid());
        }
        Ok(claims.sub)
    }

    async fn exchange<'a>(
        &self,
        cfg: &'a ProviderConfig,
        client: &'a str,
        mut params: Vec<(&'a str, &'a str)>,
    ) -> AppResult<Reply> {
        params.push(("client_id", client));
        if let Some(resource) = cfg.extra_auth_params.get("resource") {
            params.push(("resource", resource));
        }
        let response = self
            .client
            .post(&cfg.token_url)
            .form(&params)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| super::failure("OAuth server unavailable"))?;
        if response.status().is_client_error() {
            return Err(auth(
                "Authorization rejected. Verify the registration and log in again.",
            ));
        }
        let reply: Reply = serde_json::from_value(json_body(response).await?)
            .map_err(|_| auth("Invalid token response"))?;
        if reply.access_token.trim().is_empty()
            || reply
                .token_type
                .as_ref()
                .is_some_and(|t| !t.eq_ignore_ascii_case("bearer"))
        {
            return Err(auth("Expected a bearer credential"));
        }
        const PLAN: &str = "chatgpt.tokens.use.direct";
        if cfg.scopes.iter().any(|s| s == PLAN)
            && (reply.scope.is_some() || params.contains(&("grant_type", "authorization_code")))
            && !reply
                .scope
                .as_deref()
                .is_some_and(|s| s.split_whitespace().any(|v| v == PLAN))
        {
            return Err(auth("ChatGPT plan permission was not granted"));
        }
        Ok(reply)
    }

    async fn persist(
        &self,
        cfg: &ProviderConfig,
        client: String,
        reply: Reply,
        previous: Option<OAuthTokens>,
    ) -> AppResult<String> {
        let lifetime = reply.expires_in.unwrap_or(3600);
        if lifetime <= 0 {
            return Err(auth("Credential already expired"));
        }
        let tokens = OAuthTokens {
            access_token: reply.access_token,
            expires_at_ms: now()?.saturating_add(lifetime.saturating_mul(1000)),
            account_id: previous
                .as_ref()
                .and_then(|p| p.account_id.clone())
                .or(reply.account_id),
            refresh_token: reply
                .refresh_token
                .filter(|v| !v.is_empty())
                .or_else(|| previous.and_then(|p| p.refresh_token)),
        };
        let saved = Saved {
            tokens,
            client,
            binding: binding(cfg)?,
        };
        let raw =
            serde_json::to_string(&saved).map_err(|_| auth("Cannot serialize credentials"))?;
        self.vault(move |store, k| store.set_secret(k, &raw))
            .await?;
        Ok(saved.tokens.access_token)
    }

    pub(super) async fn access(
        &self,
        cfg: &ProviderConfig,
        rejected: Option<&str>,
    ) -> AppResult<String> {
        let guard = self.lock.clone().lock_owned().await;
        let saved = self
            .saved(cfg)
            .await?
            .ok_or_else(|| auth("Sign in using Login"))?;
        let old = saved.tokens;
        let now = now()?;
        let renew = match rejected {
            Some(token) => token == old.access_token,
            None => {
                old.expires_at_ms <= now
                    || old.refresh_token.is_some() && old.expires_at_ms <= now + EARLY_MS
            }
        };
        if !renew {
            return Ok(old.access_token);
        }
        let flow = self.clone();
        let cfg = cfg.clone();
        // A cancelled chat may stop waiting, but must not interrupt token rotation.
        tokio::spawn(async move {
            let _guard = guard;
            let refresh = old
                .refresh_token
                .as_deref()
                .ok_or_else(|| auth("Sign in again"))?;
            let reply = flow
                .exchange(
                    &cfg,
                    &saved.client,
                    vec![("grant_type", "refresh_token"), ("refresh_token", refresh)],
                )
                .await?;
            flow.persist(&cfg, saved.client, reply, Some(old)).await
        })
        .await
        .map_err(|_| auth("Refresh worker unavailable"))?
    }
}
