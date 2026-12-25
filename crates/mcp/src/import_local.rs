//! Explicit, read-only import. Discard credential values and allocate new key references.
use super::*;
use crate::marketplace::{skill, Bundle};
use core_domain::*;
use std::path::Path;
use uuid::Uuid;

pub fn servers(v: &Value) -> Vec<McpServerConfig> {
    let table = v
        .get("mcpServers")
        .or_else(|| v.get("mcp_servers"))
        .unwrap_or(v);
    table
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, s)| {
            let id = McpServerId(Uuid::new_v4());
            let transport = if let Some(raw) = s["url"].as_str().or_else(|| s["serverUrl"].as_str())
            {
                let needs = s.get("bearer_token_env_var").is_some()
                    || s.get("bearer_token").is_some()
                    || s.get("authToken").is_some()
                    || ["headers", "http_headers", "env_http_headers"]
                        .iter()
                        .any(|field| s[*field].as_object().is_some_and(|o| !o.is_empty()));
                McpTransport::Http {
                    url: raw.to_owned(),
                    auth_secret_key: needs.then(|| format!("mcp_{id}_bearer")),
                }
            } else {
                let command = s["command"].as_str()?.to_owned();
                let args: Vec<String> = s
                    .get("args")
                    .map(|a| serde_json::from_value(a.clone()))
                    .transpose()
                    .ok()?
                    .unwrap_or_default();
                // Never carry inline credentials, interpolation or arbitrary config values into SQLite.
                if args.iter().any(|a| {
                    a.contains(['=', '%', '{', '}'])
                        || a.contains("://")
                        || a.contains(char::is_whitespace)
                        || a.split(['/', '\\'])
                            .any(|p| p.len() > 35 && !p.contains('.'))
                }) {
                    return None;
                }
                let env_secret_keys = s["env"]
                    .as_object()
                    .into_iter()
                    .flat_map(|e| e.keys().map(String::as_str))
                    .chain(
                        s["env_vars"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str),
                    )
                    .map(|k| (k.into(), format!("mcp_{id}_{k}")))
                    .collect();
                McpTransport::Stdio {
                    command,
                    args,
                    env_secret_keys,
                }
            };
            let item = McpServerConfig {
                id,
                name: name.clone(),
                description: String::new(),
                transport,
            };
            item.validate().ok().map(|()| item)
        })
        .collect()
}
pub fn parse_config(raw: &str, is_toml: bool) -> AppResult<Vec<McpServerConfig>> {
    let value: Value = if is_toml {
        toml::from_str(raw).map_err(|_| invalid())?
    } else {
        serde_json::from_str(raw).map_err(|_| invalid())?
    };
    if value.get("mcpServers").is_none() && value.get("mcp_servers").is_none() {
        return Ok(vec![]);
    }
    Ok(servers(&value))
}
fn read(path: &Path) -> Option<String> {
    let info = path.symlink_metadata().ok()?;
    if !info.is_file() || info.len() > LIMIT as u64 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}
fn visit(path: &Path, bundle: &mut Bundle, depth: u8, budget: &mut usize) {
    if depth > 10 || *budget == 0 || !path.symlink_metadata().is_ok_and(|s| s.is_dir()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let file = entry.path();
        match entry.file_name().to_str() {
            Some("SKILL.md") => {
                if let Some(s) = read(&file).and_then(|s| skill(&s, "local").ok()) {
                    bundle.skills.push(s)
                }
            }
            Some(".mcp.json" | "plugin.json") => {
                if let Some(v) = read(&file).and_then(|s| serde_json::from_str::<Value>(&s).ok()) {
                    bundle.servers.extend(servers(&v))
                }
            }
            Some("node_modules" | ".git" | "target") => {}
            _ if entry.file_type().is_ok_and(|t| t.is_dir()) => {
                visit(&file, bundle, depth + 1, budget)
            }
            _ => {}
        }
    }
}
pub fn scan(home: &Path, app_data: Option<&Path>) -> Bundle {
    let mut out = Bundle::default();
    let mut files = [
        ".claude/settings.json",
        ".claude.json",
        ".codex/config.toml",
        ".gemini/antigravity/mcp_config.json",
        "Library/Application Support/Claude/claude_desktop_config.json",
        ".config/Claude/claude_desktop_config.json",
    ]
    .map(|p| home.join(p))
    .to_vec();
    if let Some(dir) = app_data {
        files.push(dir.join("Claude/claude_desktop_config.json"))
    }
    for f in files {
        if let Some(v) = read(&f).and_then(|s| parse_config(&s, f.ends_with("config.toml")).ok()) {
            out.servers.extend(v)
        }
    }
    let mut budget = 20000;
    for dir in [
        ".agents/skills",
        ".agents/plugins",
        ".gemini/config/skills",
        ".claude/skills",
        ".claude/plugins",
    ] {
        visit(&home.join(dir), &mut out, 0, &mut budget)
    }
    out
}
pub async fn scan_local() -> AppResult<Bundle> {
    tokio::task::spawn_blocking(|| {
        let home = std::env::home_dir().ok_or_else(invalid)?;
        let app = std::env::var_os("APPDATA");
        Ok(scan(&home, app.as_deref().map(Path::new)))
    })
    .await
    .map_err(|_| invalid())?
}
