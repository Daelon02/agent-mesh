//! Public GitHub source manifests. No repository code runs on discovery.
use super::*;
use core_domain::*;
use uuid::Uuid;
#[derive(Clone, Default)]
pub struct Bundle {
    pub servers: Vec<McpServerConfig>,
    pub skills: Vec<SkillRecord>,
}
#[derive(Clone)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub repo: String,
    pub path: String,
}
#[derive(Deserialize)]
struct Header {
    name: String,
    description: String,
}
pub fn skill(raw: &str, source: &str) -> AppResult<SkillRecord> {
    let text = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (header, body) = text
        .strip_prefix("---\n")
        .and_then(|s| s.split_once("\n---\n"))
        .ok_or_else(invalid)?;
    if header.len() > 16384 {
        return Err(invalid());
    }
    let h: Header = serde_yaml_ng::from_str(header).map_err(|_| invalid())?;
    let skill = SkillRecord {
        id: SkillId(Uuid::new_v4()),
        name: h.name,
        description: h.description,
        body: body.trim().into(),
        source: source.into(),
    };
    skill.validate()?;
    Ok(skill)
}
fn clean(path: &str) -> bool {
    path.split('/').all(|s| {
        !s.is_empty() && !matches!(s, "." | "..") && !s.contains(['\\', '?', '#', ':', '%'])
    })
}
pub fn parse(repo: &str, raw: &[u8]) -> AppResult<Vec<Plugin>> {
    if !valid_repo(repo) {
        return Err(invalid());
    }
    let root: Value = serde_json::from_slice(raw).map_err(|_| invalid())?;
    Ok(root["plugins"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .filter_map(|p| {
            let src = &p["source"];
            let external = src["repo"].as_str().or_else(|| {
                src["url"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("https://github.com/"))
                    .map(|s| s.trim_end_matches(".git"))
            });
            let repo = external.unwrap_or(repo);
            let path = src
                .as_str()
                .or_else(|| src["path"].as_str())
                .or_else(|| external.map(|_| "."))?
                .trim_start_matches("./")
                .trim_end_matches('/');
            let path = if path == "." { "" } else { path };
            if !valid_repo(repo) || (!path.is_empty() && !clean(path)) {
                return None;
            }
            Some(Plugin {
                name: p["name"].as_str()?.into(),
                description: p["description"].as_str().unwrap_or_default().into(),
                repo: repo.into(),
                path: path.into(),
            })
        })
        .collect())
}
async fn raw(client: &Client, repo: &str, path: &str) -> AppResult<Vec<u8>> {
    if !valid_repo(repo) || !clean(path) {
        return Err(invalid());
    }
    get(
        client,
        Url::parse(&format!(
            "https://raw.githubusercontent.com/{repo}/HEAD/{path}"
        ))
        .map_err(|_| invalid())?,
    )
    .await
}
pub async fn catalog(source: &MarketplaceSource) -> AppResult<Vec<Plugin>> {
    source.validate()?;
    let path = match source.format {
        MarketplaceFormat::ClaudeCode => ".claude-plugin/marketplace.json",
        MarketplaceFormat::Codex => ".agents/plugins/marketplace.json",
    };
    parse(
        &source.owner_repo,
        &raw(&client()?, &source.owner_repo, path).await?,
    )
}
pub async fn load(plugin: &Plugin) -> AppResult<Bundle> {
    let client = client()?;
    let repo = &plugin.repo;
    if !valid_repo(repo) || (!plugin.path.is_empty() && !clean(&plugin.path)) {
        return Err(invalid());
    }
    let prefix = if plugin.path.is_empty() {
        String::new()
    } else {
        format!("{}/", plugin.path)
    };
    let mut bundle = Bundle::default();
    let mut paths = vec![format!("{prefix}.mcp.json")];
    for file in [
        ".claude-plugin/plugin.json",
        ".codex-plugin/plugin.json",
        "plugin.json",
    ] {
        if let Ok(bytes) = raw(&client, repo, &format!("{prefix}{file}")).await {
            let manifest: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if let Some(path) = manifest["mcpServers"].as_str() {
                paths.push(format!("{prefix}{}", path.trim_start_matches("./")))
            } else {
                bundle.servers.extend(import_local::servers(&manifest));
            }
            break;
        }
    }
    paths.sort();
    paths.dedup();
    for path in paths {
        if let Ok(bytes) = raw(&client, repo, &path).await {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            bundle.servers.extend(import_local::servers(&v));
        }
    }
    let tree = Url::parse(&format!(
        "https://api.github.com/repos/{repo}/git/trees/HEAD?recursive=1"
    ))
    .map_err(|_| invalid())?;
    if let Ok(data) = get(&client, tree).await {
        let v: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
        for path in v["tree"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["path"].as_str())
            .filter(|p| p.starts_with(&prefix) && p.ends_with("/SKILL.md"))
            .take(32)
        {
            if let Ok(b) = raw(&client, repo, path).await {
                if let Some(record) = std::str::from_utf8(&b)
                    .ok()
                    .and_then(|s| skill(s, repo).ok())
                {
                    bundle.skills.push(record)
                }
            }
        }
    }
    if bundle.skills.is_empty() && bundle.servers.is_empty() {
        return Err(err("No supported MCP or skills found"));
    }
    Ok(bundle)
}
