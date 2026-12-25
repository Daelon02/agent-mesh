use crate::{looks_secret, validate_mcp_url, ApiServiceId, AppError, AppResult, ProviderKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiVendor {
    OpenAi,
    Gemini,
    Anthropic,
}
impl ApiVendor {
    pub fn provider(self) -> ProviderKind {
        match self {
            Self::OpenAi => ProviderKind::ChatGpt,
            Self::Gemini => ProviderKind::Gemini,
            Self::Anthropic => ProviderKind::ClaudeDesktop,
        }
    }
}
impl std::fmt::Display for ApiVendor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::Gemini => "Gemini",
        })
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiServiceConfig {
    pub id: ApiServiceId,
    pub name: String,
    pub vendor: ApiVendor,
    pub base_url: Option<String>,
    pub created_at: i64,
}
impl ApiServiceId {
    pub fn secret_key(self) -> String {
        format!("api_service_{self}_key")
    }
    pub fn from_key(key: &str) -> AppResult<Self> {
        key.strip_prefix("api_service_")
            .and_then(|s| s.strip_suffix("_key"))
            .and_then(|s| Uuid::parse_str(s).ok())
            .map(Self)
            .filter(|id| id.secret_key() == key)
            .ok_or_else(|| AppError::Validation("Select an API service".into()))
    }
}
impl ApiServiceConfig {
    pub fn secret_key(&self) -> String {
        self.id.secret_key()
    }
    pub fn validate(&self) -> AppResult<()> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 160
            || self.name.contains(char::is_control)
            || sensitive(&self.name)
        {
            return Err(AppError::Validation("Invalid API service name".into()));
        }
        if let Some(raw) = &self.base_url {
            let host = raw
                .split_once("://")
                .and_then(|(_, s)| s.split(['/', ':']).next());
            if validate_mcp_url(raw).is_err()
                || sensitive(raw)
                || raw.contains('%')
                || matches!(host, None | Some(""))
                || (raw.starts_with("http:") && !matches!(host, Some("localhost" | "127.0.0.1")))
            {
                return Err(AppError::Validation("Invalid API base URL".into()));
            }
        }
        Ok(())
    }
}
fn sensitive(s: &str) -> bool {
    looks_secret(s)
        || s.split(['/', ' ', ':', '='])
            .any(|part| part.to_ascii_lowercase().starts_with("sk-"))
}
