use super::*;
use core_domain::*;
use uuid::Uuid;
const PUBLIC: &str = "https://registry.modelcontextprotocol.io";
pub struct Registry {
    base: Url,
    http: Client,
}
#[derive(Clone, Default)]
pub struct Page {
    pub servers: Vec<Entry>,
    pub next_cursor: Option<String>,
}
#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub description: String,
    pub version: String,
    pub packages: Vec<Value>,
    pub remotes: Vec<Value>,
}
impl Registry {
    pub fn new() -> AppResult<Self> {
        Self::at(&std::env::var("AGENT_MESH_MCP_REGISTRY_URL").unwrap_or_else(|_| PUBLIC.into()))
    }
    pub fn at(base: &str) -> AppResult<Self> {
        Ok(Self {
            base: validate_mcp_url(base)?,
            http: client()?,
        })
    }
    pub async fn search(&self, search: &str, cursor: Option<&str>) -> AppResult<Page> {
        let mut url = self.base.join("/v0.1/servers").map_err(|_| invalid())?;
        url.query_pairs_mut()
            .append_pair("search", search)
            .append_pair("limit", "30");
        if let Some(c) = cursor {
            url.query_pairs_mut().append_pair("cursor", c);
        }
        let page: Value =
            serde_json::from_slice(&get(&self.http, url).await?).map_err(|_| invalid())?;
        Ok(Page {
            servers: page["servers"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .filter_map(Entry::parse)
                .collect(),
            next_cursor: page["metadata"]["nextCursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_owned),
        })
    }
    pub async fn latest(&self, name: &str) -> AppResult<Entry> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .clear()
            .extend(["v0.1", "servers", name, "versions", "latest"]);
        let v: Value =
            serde_json::from_slice(&get(&self.http, url).await?).map_err(|_| invalid())?;
        Entry::parse(&v).ok_or_else(invalid)
    }
}
impl Entry {
    pub fn parse(v: &Value) -> Option<Self> {
        let x = v.get("server").unwrap_or(v);
        Some(Self {
            name: x["name"].as_str()?.into(),
            description: x["description"].as_str().unwrap_or_default().into(),
            version: x["version"].as_str().unwrap_or_default().into(),
            packages: x["packages"].as_array().cloned().unwrap_or_default(),
            remotes: x["remotes"].as_array().cloned().unwrap_or_default(),
        })
    }
    pub fn configs(&self) -> Vec<McpServerConfig> {
        let mut configs = vec![];
        for r in &self.remotes {
            if r["type"] != "streamable-http" {
                continue;
            }
            let Some(url) = r["url"].as_str() else {
                continue;
            };
            let headers = r["headers"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if headers.iter().any(|h| {
                h["isRequired"] == true
                    && !h["name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("authorization"))
            }) {
                continue;
            }
            let id = McpServerId(Uuid::new_v4());
            let auth_secret_key = headers
                .iter()
                .any(|h| {
                    h["name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case("authorization"))
                })
                .then(|| format!("mcp_{id}_bearer"));
            configs.push(McpServerConfig {
                id,
                name: self.name.clone(),
                description: self.description.clone(),
                transport: McpTransport::Http {
                    url: url.into(),
                    auth_secret_key,
                },
            });
        }
        for p in &self.packages {
            let Some(package) = p["identifier"].as_str().filter(|s| {
                !s.is_empty()
                    && !s.starts_with(['-', '.', '/'])
                    && !s.contains("..")
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_@-./".contains(&b))
            }) else {
                continue;
            };
            if p["transport"]["type"]
                .as_str()
                .is_some_and(|t| t != "stdio")
            {
                continue;
            }
            let version = p["version"].as_str().filter(|s| !s.is_empty());
            if version.is_some_and(|v| {
                !v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
            }) {
                continue;
            }
            if package.contains('/')
                && !(p["registryType"] == "npm"
                    && package.starts_with('@')
                    && package.matches('/').count() == 1)
            {
                continue;
            }
            let (cmd, mut args) = match p["registryType"].as_str() {
                Some("npm") => (
                    "npx",
                    vec![
                        "-y".into(),
                        version.map_or_else(|| package.into(), |v| format!("{package}@{v}")),
                    ],
                ),
                Some("pypi") => (
                    "uvx",
                    vec![version.map_or_else(|| package.into(), |v| format!("{package}=={v}"))],
                ),
                _ => continue,
            };
            for a in p["packageArguments"].as_array().into_iter().flatten() {
                if a["isSecret"] == true {
                    continue;
                }
                if let Some(flag) = a["name"].as_str() {
                    args.push(flag.into())
                }
                if let Some(value) = a["value"].as_str() {
                    args.push(value.into())
                }
            }
            let id = McpServerId(Uuid::new_v4());
            let env_secret_keys = p["environmentVariables"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| e["isRequired"] != false)
                .filter_map(|e| e["name"].as_str())
                .map(|k| (k.into(), format!("mcp_{id}_{k}")))
                .collect();
            configs.push(McpServerConfig {
                id,
                name: self.name.clone(),
                description: self.description.clone(),
                transport: McpTransport::Stdio {
                    command: cmd.into(),
                    args,
                    env_secret_keys,
                },
            });
        }
        configs.retain(|c| c.validate().is_ok());
        configs
    }
}
