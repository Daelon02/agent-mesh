use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env_secret_keys: BTreeMap<String, String>,
    },
    Http {
        url: String,
        auth_secret_key: Option<String>,
    },
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub id: McpServerId,
    pub name: String,
    pub description: String,
    pub transport: McpTransport,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpApprovalPolicy {
    #[default]
    AskInInbox,
    Auto,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMcpBinding {
    #[serde(default)]
    pub allowed_tools: Option<Vec<String>>,
    pub agent_id: AgentId,
    pub server_id: McpServerId,
    pub model: Option<ModelId>,
    pub policy: McpApprovalPolicy,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSkillBinding {
    pub agent_id: AgentId,
    pub skill_id: SkillId,
    pub model: Option<ModelId>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub id: SkillId,
    pub name: String,
    pub description: String,
    pub body: String,
    pub source: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MarketplaceFormat {
    ClaudeCode,
    Codex,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceSource {
    pub id: MarketplaceId,
    pub owner_repo: String,
    pub format: MarketplaceFormat,
    pub created_at: i64,
}

fn invalid() -> AppError {
    AppError::Validation("Invalid plugin settings or inline credentials".into())
}
pub fn validate_mcp_url(raw: &str) -> AppResult<url::Url> {
    if !(raw.starts_with("https://") || raw.starts_with("http://"))
        || raw.contains(char::is_control)
    {
        return Err(invalid());
    }
    let url = url::Url::parse(raw).map_err(|_| invalid())?;
    if !(url.scheme() == "https"
        || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost"))))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
        || raw.contains(['\\', '@'])
        || raw.contains(char::is_whitespace)
        || raw.len() > 2048
        || looks_secret(raw)
    {
        return Err(invalid());
    }
    Ok(url)
}
pub fn valid_repo(s: &str) -> bool {
    let valid = |p: &str| {
        !p.is_empty()
            && !p.starts_with('.')
            && p.len() <= 100
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    !looks_secret(s) && s.split_once('/').is_some_and(|(a, b)| valid(a) && valid(b))
}
pub fn looks_secret(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    [
        "bearer ",
        "sk-proj-",
        "sk-ant-",
        "ghp_",
        "github_pat_",
        "aiza",
        "-----begin private key",
        "xoxb-",
        "eyjhbg",
    ]
    .iter()
    .any(|x| lower.contains(x))
        || [
            "token",
            "api-key",
            "api_key",
            "apikey",
            "password",
            "secret",
            "authorization",
            "access-key",
            "cookie",
        ]
        .iter()
        .any(|key| {
            lower.contains(&format!("--{key}"))
                || lower.contains(&format!("{key}="))
                || lower.contains(&format!("{key}:"))
        })
}
fn valid_env(s: &str) -> bool {
    let upper = s.to_ascii_uppercase();
    s.as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && s.len() <= 96
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !matches!(
            upper.as_str(),
            "PATH"
                | "TMP"
                | "TEMP"
                | "TMPDIR"
                | "USERPROFILE"
                | "APPDATA"
                | "LOCALAPPDATA"
                | "LANG"
                | "PATHEXT"
                | "HOME"
                | "COMSPEC"
                | "NODE_OPTIONS"
                | "NODE_PATH"
                | "BASH_ENV"
                | "ENV"
                | "RUSTC_WRAPPER"
                | "SYSTEMROOT"
        )
        && !["LD_", "DYLD_", "PYTHON", "NPM_CONFIG_"]
            .iter()
            .any(|p| upper.starts_with(p))
}
impl McpServerConfig {
    pub fn secret_key(&self, field: &str) -> String {
        format!("mcp_{}_{}", self.id, field)
    }
    pub fn validate(&self) -> AppResult<()> {
        if self.name.trim().is_empty()
            || self.name.contains(char::is_control)
            || self.name.len() > 200
            || self.description.len() > 4096
            || looks_secret(&self.name)
            || looks_secret(&self.description)
        {
            return Err(invalid());
        }
        match &self.transport {
            McpTransport::Http {
                url,
                auth_secret_key,
            } => {
                validate_mcp_url(url)?;
                if auth_secret_key
                    .as_ref()
                    .is_some_and(|k| *k != self.secret_key("bearer"))
                {
                    return Err(invalid());
                }
            }
            McpTransport::Stdio {
                command,
                args,
                env_secret_keys,
            } => {
                let exe = command
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let name = exe.strip_suffix(".exe").unwrap_or(&exe);
                let path = std::path::Path::new(command);
                if name.is_empty()
                    || exe.ends_with(['.', ' '])
                    || looks_secret(command)
                    || command.len() > 1024
                    || command.starts_with(['-', '\\'])
                    || command.contains("..")
                    || command.contains(char::is_control)
                    || !command
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._-/\\: ".contains(c))
                    || (!path.is_absolute() && command.contains([' ', ':', '/', '\\']))
                    || matches!(
                        name,
                        "sh" | "cmd"
                            | "bash"
                            | "zsh"
                            | "dash"
                            | "fish"
                            | "pwsh"
                            | "powershell"
                            | "powershell_ise"
                            | "cscript"
                            | "wscript"
                            | "env"
                            | "mshta"
                            | "rundll32"
                            | "regsvr32"
                            | "sudo"
                            | "start"
                            | "explorer"
                            | "curl"
                            | "wget"
                    )
                    || [".bat", ".cmd", ".ps1", ".vbs", ".sh"]
                        .iter()
                        .any(|ext| exe.ends_with(ext))
                    || args.len() > 64
                    || args.iter().any(|a| {
                        a.len() > 2048
                            || a.contains(char::is_control)
                            || a.contains([';', '|', '&', '<', '>', '$', '\u{60}'])
                            || looks_secret(a)
                            || a.contains("://")
                            || a.contains(['%', '{', '}'])
                            || matches!(
                                a.to_ascii_lowercase().as_str(),
                                "--auth"
                                    | "--key"
                                    | "--headers"
                                    | "--header"
                                    | "--credentials"
                                    | "--access-token"
                                    | "--access_token"
                                    | "-h:"
                            )
                            || matches!(a.as_str(), "-c" | "-e" | "--eval" | "-Command" | "/c")
                            || a.starts_with("--eval=")
                    })
                    || env_secret_keys
                        .iter()
                        .any(|(k, v)| !valid_env(k) || *v != self.secret_key(k))
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}
impl SkillRecord {
    pub fn validate(&self) -> AppResult<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 160
            || self.source.len() > 1024
            || self.name.contains(char::is_control)
            || self.body.len() > 262144
            || self.body.trim().is_empty()
            || self.description.len() > 4096
            || [&self.name, &self.description, &self.body, &self.source]
                .iter()
                .any(|s| looks_secret(s))
        {
            return Err(invalid());
        }
        Ok(())
    }
}
impl MarketplaceSource {
    pub fn validate(&self) -> AppResult<()> {
        if valid_repo(&self.owner_repo) {
            Ok(())
        } else {
            Err(invalid())
        }
    }
}
