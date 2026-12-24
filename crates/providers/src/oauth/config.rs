use super::{auth, AppError, AppResult, ProviderKind};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use storage::SecretStore;
use tokio::{fs, io::AsyncWriteExt};
use url::Url;

pub const KINDS: [ProviderKind; 3] = [
    ProviderKind::ChatGpt,
    ProviderKind::Gemini,
    ProviderKind::ClaudeDesktop,
];

pub fn config_path(root: &Path) -> PathBuf {
    std::env::var_os("AGENT_MESH_OAUTH_CONFIG")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("oauth_providers.json"))
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum WireProtocol {
    OpenAiResponses,
    OpenAiChatCompletions,
    GeminiGenerateContent,
    AnthropicMessages,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub client_id: String,
    pub authorize_url: String,
    pub token_url: String,
    pub api_base_url: String,
    pub models_path: String,
    pub scopes: Vec<String>,
    #[serde(default)]
    pub callback_port: u16,
    #[serde(default)]
    pub audience: Option<String>,
    #[serde(default)]
    pub oidc_issuer: Option<String>,
    #[serde(default)]
    pub extra_auth_params: BTreeMap<String, String>,
    pub protocol: WireProtocol,
}

fn invalid(s: &str) -> AppError {
    AppError::Validation(format!("OAuth configuration: {s}"))
}

pub(super) fn endpoint(raw: &str) -> AppResult<Url> {
    let url = Url::parse(raw).map_err(|_| invalid("expected an absolute HTTPS URL"))?;
    let secure = url.scheme() == "https"
        || (cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1"));
    if !secure
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || raw.contains(['\\', '"'])
        || raw.contains(char::is_whitespace)
        || raw.contains(char::is_control)
    {
        return Err(invalid(
            "use HTTPS URLs without credentials, query parameters or fragments",
        ));
    }
    Ok(url)
}

impl ProviderConfig {
    pub(super) fn api(&self, path: &str) -> AppResult<Url> {
        let mut url = endpoint(&self.api_base_url)?;
        let path = path.trim_start_matches('/');
        if path.split('/').any(|s| {
            s.is_empty()
                || s == "."
                || s == ".."
                || !s
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.:~".contains(&c))
        }) {
            return Err(invalid("expected a relative API path"));
        }
        url.path_segments_mut()
            .map_err(|_| invalid("invalid API URL"))?
            .pop_if_empty()
            .extend(path.split('/'));
        Ok(url)
    }

    fn validate(&self) -> AppResult<()> {
        if self.client_id.trim().is_empty() {
            return Err(invalid(
                "set client_id in oauth_providers.json (Logs & Diagnostics shows the path)",
            ));
        }
        endpoint(&self.authorize_url)?;
        endpoint(&self.token_url)?;
        if let Some(issuer) = &self.oidc_issuer {
            endpoint(issuer)?;
        }
        if self.extra_auth_params.contains_key("agent_name_hint") && self.oidc_issuer.is_none() {
            return Err(invalid("dynamic registration requires oidc_issuer"));
        }
        self.api(&self.models_path)?;
        if self
            .scopes
            .iter()
            .any(|s| s.is_empty() || s.contains(char::is_whitespace))
        {
            return Err(invalid("use one scope per array item"));
        }
        for key in self.extra_auth_params.keys() {
            if !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                || key.is_empty()
                || matches!(
                    key.to_ascii_lowercase().as_str(),
                    "nonce"
                        | "id_token_hint"
                        | "client_id"
                        | "client_secret"
                        | "access_token"
                        | "refresh_token"
                        | "code"
                        | "code_verifier"
                        | "code_challenge"
                        | "code_challenge_method"
                        | "redirect_uri"
                        | "state"
                        | "response_type"
                        | "scope"
                        | "audience"
                        | "request"
                        | "request_uri"
                )
            {
                return Err(invalid("reserved or invalid extra_auth_params key"));
            }
        }
        Ok(())
    }
}

pub async fn ensure_config(root: &Path) -> AppResult<PathBuf> {
    let path = config_path(root);
    create_template(path).await
}

pub(super) async fn create_template(path: PathBuf) -> AppResult<PathBuf> {
    if fs::try_exists(&path).await? {
        return Ok(path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let template = KINDS
        .into_iter()
        .map(|kind| (format!("{kind:?}"), blank(kind)))
        .collect::<BTreeMap<_, _>>();
    let json =
        serde_json::to_vec_pretty(&template).map_err(|_| invalid("cannot serialize template"))?;
    match fs::File::create_new(&path).await {
        Ok(mut file) => {
            file.write_all(&json).await?;
            file.flush().await?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    Ok(path)
}

fn blank(kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        client_id: String::new(),
        authorize_url: String::new(),
        token_url: String::new(),
        api_base_url: String::new(),
        models_path: "models".into(),
        scopes: vec![],
        callback_port: 0,
        audience: None,
        oidc_issuer: None,
        extra_auth_params: BTreeMap::new(),
        protocol: match kind {
            ProviderKind::Gemini => WireProtocol::GeminiGenerateContent,
            ProviderKind::ClaudeDesktop => WireProtocol::AnthropicMessages,
            _ => WireProtocol::OpenAiResponses,
        },
    }
}

const GOOGLE_CLIENT: &str = "oauth_google_desktop_client";
const PRESETS: &str = env!("AGENT_MESH_PUBLIC_OAUTH_PRESETS");

pub fn validate_google_client(id: &str) -> AppResult<()> {
    if !id
        .strip_suffix(".apps.googleusercontent.com")
        .is_some_and(|prefix| {
            !prefix.is_empty()
                && prefix.len() <= 200
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(invalid(
            "enter the Desktop client ID ending in .apps.googleusercontent.com",
        ));
    }
    Ok(())
}

pub async fn save_google_client(id: String, store: Arc<dyn SecretStore>) -> AppResult<()> {
    validate_google_client(&id)?;
    tokio::task::spawn_blocking(move || store.set_secret(GOOGLE_CLIENT, &id))
        .await
        .map_err(|_| auth("Keyring worker unavailable"))?
}

// Use presets only for an untouched template. Never mix defaults with a
// partially configured authorization server or send a saved ID to another host.
async fn resolve(
    path: &Path,
    kind: ProviderKind,
    store: Arc<dyn SecretStore>,
) -> AppResult<Option<ProviderConfig>> {
    let raw = fs::read(path)
        .await
        .map_err(|_| auth("Cannot read OAuth configuration. See Logs & Diagnostics."))?;
    let mut configs: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| invalid("invalid JSON"))?;
    let value = configs
        .get_mut(format!("{kind:?}"))
        .ok_or_else(|| invalid("missing provider"))?
        .take();
    let config: ProviderConfig =
        serde_json::from_value(value).map_err(|_| invalid("invalid fields"))?;
    let mut empty = blank(kind);
    empty.callback_port = config.callback_port;
    if kind == ProviderKind::Gemini {
        empty.client_id.clone_from(&config.client_id);
    }
    if config != empty {
        config.validate()?;
        return Ok(Some(config));
    }
    if kind == ProviderKind::ClaudeDesktop {
        return Err(invalid("Claude requires a registered OAuth integration with Messages API access. Configure ClaudeDesktop in oauth_providers.json."));
    }
    let mut defaults: BTreeMap<String, ProviderConfig> = serde_json::from_str(PRESETS)
        .map_err(|_| invalid("invalid public registration settings"))?;
    let mut preset = defaults
        .remove(&format!("{kind:?}"))
        .ok_or_else(|| invalid("missing public registration settings"))?;
    preset.callback_port = config.callback_port;
    if kind == ProviderKind::Gemini {
        let id = if !config.client_id.is_empty() {
            config.client_id
        } else if let Ok(client) = std::env::var("AGENT_MESH_GEMINI_CLIENT_ID") {
            client
        } else {
            match tokio::task::spawn_blocking(move || store.get_secret(GOOGLE_CLIENT))
                .await
                .map_err(|_| auth("Keyring worker unavailable"))?
            {
                Ok(value) => value,
                Err(AppError::NotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            }
        };
        validate_google_client(&id)?;
        preset.client_id = id;
    }
    preset.validate()?;
    Ok(Some(preset))
}

pub async fn google_client_needed(root: &Path, store: Arc<dyn SecretStore>) -> AppResult<bool> {
    Ok(resolve(&config_path(root), ProviderKind::Gemini, store)
        .await?
        .is_none())
}

pub(super) async fn load(
    path: &Path,
    kind: ProviderKind,
    store: Arc<dyn SecretStore>,
) -> AppResult<ProviderConfig> {
    resolve(path, kind, store)
        .await?
        .ok_or_else(|| invalid("use Login to connect a Google Desktop client ID"))
}

pub async fn configured(root: &Path) -> Vec<(ProviderKind, bool)> {
    let kind = ProviderKind::ChatGpt;
    vec![(
        kind,
        load(
            &config_path(root),
            kind,
            Arc::new(storage::KeyringSecretStore),
        )
        .await
        .is_ok(),
    )]
}
