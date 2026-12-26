use super::*;
use core_domain::*;
use mcp::{McpClient, McpToolDescriptor, McpToolOutput};
use providers::{ToolHost, ToolSpec};
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Mutex as SyncMutex, time::Duration};
use storage::SecretStore;
use tokio::sync::oneshot;
use uuid::Uuid;

const DISCOVERY: Duration = Duration::from_secs(35);
const APPROVAL: Duration = Duration::from_secs(300);
#[derive(Clone, Default)]
pub struct PluginCatalog {
    pub servers: Vec<McpServerConfig>,
    pub skills: Vec<SkillRecord>,
    pub sources: Vec<MarketplaceSource>,
    pub bindings: Vec<AgentMcpBinding>,
    pub skill_bindings: Vec<AgentSkillBinding>,
    pub configured: HashSet<String>,
    pub tools: HashMap<McpServerId, Vec<McpToolDescriptor>>,
}
#[derive(Clone)]
pub enum PluginChange {
    Server(McpServerConfig),
    Skill(SkillRecord),
    Marketplace(MarketplaceSource),
    DeleteServer(McpServerId),
    DeleteSkill(SkillId),
    DeleteMarketplace(MarketplaceId),
    Bind(AgentMcpBinding),
    Unbind(AgentId, McpServerId),
    SkillBind(AgentSkillBinding),
    SkillUnbind(AgentId, SkillId),
}
#[derive(Clone, Debug)]
pub struct ToolApproval {
    pub id: ToolCallId,
    pub run: RunId,
    pub chat: ChatId,
    pub agent: AgentId,
    pub label: String,
    pub fields: Vec<String>,
}
struct Pending {
    request: ToolApproval,
    answer: oneshot::Sender<bool>,
}
struct Connection {
    cfg: McpServerConfig,
    client: McpClient,
    tools: Vec<McpToolDescriptor>,
}
pub struct McpManager {
    secrets: Arc<dyn SecretStore>,
    clients: Mutex<HashMap<McpServerId, Arc<Connection>>>,
    pending: SyncMutex<HashMap<ToolCallId, Pending>>,
    events: broadcast::Sender<OrchestratorEvent>,
}
pub fn secret_fields(cfg: &McpServerConfig) -> Vec<(String, String)> {
    match &cfg.transport {
        McpTransport::Http {
            auth_secret_key, ..
        } => auth_secret_key
            .iter()
            .map(|s| ("Bearer".into(), s.clone()))
            .collect(),
        McpTransport::Stdio {
            env_secret_keys, ..
        } => env_secret_keys
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}
impl McpManager {
    pub(super) fn new(
        secrets: Arc<dyn SecretStore>,
        events: broadcast::Sender<OrchestratorEvent>,
    ) -> Self {
        Self {
            secrets,
            clients: Mutex::default(),
            pending: SyncMutex::default(),
            events,
        }
    }
    pub fn pending(&self) -> Vec<ToolApproval> {
        self.pending
            .lock()
            .map(|all| all.values().map(|p| p.request.clone()).collect())
            .unwrap_or_default()
    }
    pub fn decide(&self, id: ToolCallId, allow: bool) -> AppResult<()> {
        let p = self
            .pending
            .lock()
            .ok()
            .and_then(|mut all| all.remove(&id))
            .ok_or_else(|| AppError::NotFound("tool request".into()))?;
        p.answer.send(allow).map_err(|_| AppError::Cancelled)
    }
    async fn connect(&self, cfg: &McpServerConfig, force: bool) -> AppResult<Arc<Connection>> {
        if !force {
            if let Some(c) = self
                .clients
                .lock()
                .await
                .get(&cfg.id)
                .filter(|c| c.cfg == *cfg)
                .cloned()
            {
                return Ok(c);
            }
        }
        let client = McpClient::new(cfg.clone(), self.secrets.clone())?;
        let tools = tokio::time::timeout(DISCOVERY, client.list_tools())
            .await
            .map_err(|_| AppError::Provider("MCP discovery timed out".into()))??;
        let c = Arc::new(Connection {
            cfg: cfg.clone(),
            client,
            tools,
        });
        let mut clients = self.clients.lock().await;
        if !force {
            if let Some(active) = clients.get(&cfg.id).filter(|x| x.cfg == *cfg) {
                return Ok(active.clone());
            }
        }
        clients.insert(cfg.id, c.clone());
        Ok(c)
    }
    pub async fn discover(&self, cfg: &McpServerConfig) -> AppResult<Vec<McpToolDescriptor>> {
        Ok(self.connect(cfg, true).await?.tools.clone())
    }
    pub async fn call_tool(
        &self,
        id: McpServerId,
        name: &str,
        args: Value,
        cancel: CancellationToken,
    ) -> AppResult<McpToolOutput> {
        let c = self
            .clients
            .lock()
            .await
            .get(&id)
            .cloned()
            .ok_or_else(|| AppError::NotFound("MCP server".into()))?;
        if !c.tools.iter().any(|t| t.name == name) {
            return Err(AppError::Validation("Unknown tool".into()));
        }
        c.client.call_tool(name, args, cancel).await
    }
    async fn forget(&self, cfg: &McpServerConfig) -> AppResult<()> {
        self.clients.lock().await.remove(&cfg.id);
        let keys = secret_fields(cfg);
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || {
            for (_, key) in keys {
                match secrets.delete_secret(&key) {
                    Ok(()) | Err(AppError::NotFound(_)) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| AppError::SecretStore("keyring".into()))?
    }
    pub async fn save_secret(
        &self,
        cfg: &McpServerConfig,
        key: String,
        value: String,
    ) -> AppResult<()> {
        cfg.validate()?;
        if !secret_fields(cfg).iter().any(|(_, k)| k == &key)
            || value.trim().is_empty()
            || value.contains(char::is_control)
        {
            return Err(AppError::Validation("Invalid MCP credential".into()));
        }
        let secrets = self.secrets.clone();
        tokio::task::spawn_blocking(move || secrets.set_secret(&key, &value))
            .await
            .map_err(|_| AppError::SecretStore("keyring".into()))??;
        self.clients.lock().await.remove(&cfg.id);
        Ok(())
    }
}
impl MeshOrchestrator {
    pub fn mcp(&self) -> &McpManager {
        &self.mcp
    }
    pub async fn plugins(&self) -> AppResult<PluginCatalog> {
        let servers = self.repo.list_mcp_servers().await?;
        let keys = servers.iter().flat_map(secret_fields).collect::<Vec<_>>();
        let store = self.mcp.secrets.clone();
        let configured = tokio::task::spawn_blocking(move || {
            keys.into_iter()
                .filter_map(|(_, key)| store.get_secret(&key).ok().map(|_| key))
                .collect()
        })
        .await
        .map_err(|_| AppError::SecretStore("keyring".into()))?;
        let tools = self
            .mcp
            .clients
            .lock()
            .await
            .iter()
            .map(|(id, c)| (*id, c.tools.clone()))
            .collect();
        Ok(PluginCatalog {
            servers,
            configured,
            tools,
            skills: self.repo.list_skills().await?,
            sources: self.repo.list_marketplaces().await?,
            bindings: self.repo.list_mcp_bindings().await?,
            skill_bindings: self.repo.list_skill_bindings().await?,
        })
    }
    pub async fn change_plugin(&self, change: PluginChange) -> AppResult<()> {
        use PluginChange::*;
        match change {
            Server(c) => {
                c.validate()?;
                match self.repo.get_mcp_server(c.id).await {
                    Ok(old) if old.transport != c.transport => {
                        // A new endpoint or command must not inherit credentials or automatic access.
                        self.mcp.forget(&old).await?;
                        for binding in self
                            .repo
                            .list_mcp_bindings()
                            .await?
                            .into_iter()
                            .filter(|b| b.server_id == c.id)
                        {
                            self.repo.unbind_mcp(binding.agent_id, c.id).await?;
                        }
                    }
                    Ok(_) | Err(AppError::NotFound(_)) => {}
                    Err(e) => return Err(e),
                }
                self.repo.save_mcp_server(&c).await?;
                self.mcp.clients.lock().await.remove(&c.id);
            }
            DeleteServer(id) => {
                let c = self.repo.get_mcp_server(id).await?;
                self.mcp.forget(&c).await?;
                self.repo.delete_mcp_server(id).await?;
            }
            Skill(s) => self.repo.save_skill(&s).await?,
            Marketplace(m) => self.repo.save_marketplace(&m).await?,
            DeleteSkill(id) => self.repo.delete_skill(id).await?,
            DeleteMarketplace(id) => self.repo.delete_marketplace(id).await?,
            Bind(b) => self.repo.bind_mcp(&b).await?,
            Unbind(a, s) => self.repo.unbind_mcp(a, s).await?,
            SkillBind(b) => self.repo.bind_skill(&b).await?,
            SkillUnbind(a, s) => self.repo.unbind_skill(a, s).await?,
        }
        Ok(())
    }
    pub(super) async fn prepare_tools(
        &self,
        agent: &AgentConfig,
        chat: ChatId,
        run: RunId,
        cancel: CancellationToken,
        request: &mut providers::ChatRequest,
    ) -> AppResult<String> {
        let (rules, entries) = self.context_plugins(agent, Discovery::Connect).await?;
        if !entries.is_empty() {
            request.tools = Some(Arc::new(Host {
                manager: self.mcp.clone(),
                repo: self.repo.clone(),
                entries,
                chat,
                run,
                cancel,
            }))
        }
        Ok(rules)
    }
    pub(super) async fn plugin_budget(&self, agent: &AgentConfig) -> AppResult<(u32, u32)> {
        let (skills, entries) = self.context_plugins(agent, Discovery::Cached).await?;
        let schemas = entries
            .into_iter()
            .map(|e| {
                let t = e.spec;
                json!({"name":t.name,"description":t.description,"parameters":t.schema})
            })
            .collect::<Vec<_>>();
        Ok((
            estimated_tokens(&skills),
            if schemas.is_empty() {
                0
            } else {
                estimated_tokens(&Value::Array(schemas).to_string())
            },
        ))
    }
    async fn context_plugins(
        &self,
        agent: &AgentConfig,
        mode: Discovery,
    ) -> AppResult<(String, Vec<Entry>)> {
        let matches = |id, model: &Option<ModelId>| {
            agent.id == id && (model.is_none() || *model == agent.selected_model)
        };
        let mut skills = self.repo.list_skill_bindings().await?;
        skills.sort_by_key(|b| b.skill_id.0);
        let mut rules = Vec::new();
        for b in skills.into_iter().filter(|b| matches(b.agent_id, &b.model)) {
            let skill = self.repo.get_skill(b.skill_id).await?;
            rules.push(format!("## {}\n{}", skill.name, skill.body));
        }
        let mut entries = Vec::new();
        let mut bindings = self.repo.list_mcp_bindings().await?;
        bindings.sort_by_key(|b| b.server_id.0);
        for b in bindings
            .into_iter()
            .filter(|b| matches(b.agent_id, &b.model))
        {
            let allowed = b
                .allowed_tools
                .as_ref()
                .map(|names| names.iter().map(String::as_str).collect::<HashSet<_>>());
            if allowed.as_ref().is_some_and(HashSet::is_empty) {
                continue;
            }
            let cfg = self.repo.get_mcp_server(b.server_id).await?;
            let server = match mode {
                Discovery::Connect => self.mcp.connect(&cfg, false).await?,
                Discovery::Cached => {
                    let cached = self
                        .mcp
                        .clients
                        .lock()
                        .await
                        .get(&cfg.id)
                        .filter(|c| c.cfg == cfg)
                        .cloned();
                    let Some(c) = cached else { continue };
                    c
                }
            };
            let mut tools = server
                .tools
                .iter()
                .filter(|t| {
                    allowed
                        .as_ref()
                        .is_none_or(|set| set.contains(t.name.as_str()))
                })
                .collect::<Vec<_>>();
            tools.sort_by(|a, b| a.name.cmp(&b.name));
            let binding = Arc::new(b);
            for tool in tools {
                let alias = format!(
                    "mesh_{}_{}",
                    entries.len(),
                    tool.name
                        .chars()
                        .map(|c| if c == '.' { '_' } else { c })
                        .take(48)
                        .collect::<String>()
                );
                entries.push(Entry {
                    spec: ToolSpec {
                        name: alias,
                        description: format!("{} · {}: {}", cfg.name, tool.name, tool.description),
                        schema: tool.input_schema.clone(),
                    },
                    label: format!("{}.{}", cfg.name, tool.name),
                    name: tool.name.clone(),
                    binding: binding.clone(),
                    server: server.clone(),
                });
            }
        }
        Ok((rules.join("\n\n"), entries))
    }
    pub async fn tool_artifacts(&self, chat: ChatId) -> AppResult<Vec<ToolArtifact>> {
        self.repo.tool_artifacts(chat).await
    }
    pub async fn tool_output(&self, chat: ChatId, id: ToolCallId) -> AppResult<String> {
        self.repo.tool_output(chat, id).await
    }
}
enum Discovery {
    Connect,
    Cached,
}
struct Entry {
    spec: ToolSpec,
    label: String,
    name: String,
    binding: Arc<AgentMcpBinding>,
    server: Arc<Connection>,
}
struct Host {
    manager: Arc<McpManager>,
    repo: Arc<dyn MeshRepository>,
    entries: Vec<Entry>,
    chat: ChatId,
    run: RunId,
    cancel: CancellationToken,
}
struct CallGuard<'a> {
    manager: &'a McpManager,
    request: ToolApproval,
    success: bool,
}
impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut p) = self.manager.pending.lock() {
            p.remove(&self.request.id);
        }
        let _ = self.manager.events.send(OrchestratorEvent::ToolFinished {
            call: self.request.clone(),
            success: self.success,
        });
    }
}
#[async_trait::async_trait]
impl ToolHost for Host {
    fn tools(&self) -> Vec<ToolSpec> {
        self.entries.iter().map(|e| e.spec.clone()).collect()
    }
    async fn call(&self, name: &str, arguments: Value) -> AppResult<Value> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.spec.name == name)
            .ok_or_else(|| AppError::Validation("Unknown tool".into()))?;
        let binding = &entry.binding;
        let fields = arguments
            .as_object()
            .ok_or_else(|| AppError::Validation("Invalid tool input".into()))?
            .keys()
            .take(16)
            .map(|s| s.chars().take(50).collect())
            .collect();
        let request = ToolApproval {
            id: ToolCallId(Uuid::now_v7()),
            agent: binding.agent_id,
            run: self.run,
            chat: self.chat,
            label: entry.label.clone(),
            fields,
        };
        let mut guard = CallGuard {
            manager: &self.manager,
            request: request.clone(),
            success: false,
        };
        if binding.policy == McpApprovalPolicy::AskInInbox {
            let (tx, rx) = oneshot::channel();
            self.manager
                .pending
                .lock()
                .map_err(|_| AppError::Cancelled)?
                .insert(
                    request.id,
                    Pending {
                        request: request.clone(),
                        answer: tx,
                    },
                );
            let _ = self
                .manager
                .events
                .send(OrchestratorEvent::ToolApprovalRequested { call: request });
            let allowed = tokio::select! {
                _ = self.cancel.cancelled() => return Err(AppError::Cancelled),
                r = tokio::time::timeout(APPROVAL,rx) => matches!(r,Ok(Ok(true))),
            };
            if !allowed {
                return Ok(
                    json!({"isError":true,"content":[{"type":"text","text":"Tool request denied"}]}),
                );
            }
        }
        // Re-check after a possibly long approval wait. Never dispatch to a replaced connection.
        if !self.repo.list_mcp_bindings().await?.contains(binding)
            || self.repo.get_mcp_server(binding.server_id).await? != entry.server.cfg
            || !self
                .manager
                .clients
                .lock()
                .await
                .get(&binding.server_id)
                .is_some_and(|c| Arc::ptr_eq(c, &entry.server))
        {
            return Err(AppError::Cancelled);
        }
        let output = entry
            .server
            .client
            .call_tool(&entry.name, arguments, self.cancel.clone())
            .await?;
        let value = serde_json::to_value(&output)
            .map_err(|_| AppError::Provider("Invalid MCP result".into()))?;
        let full = value.to_string();
        let result = if full.len() > 12 * 1024 {
            let artifact = ToolArtifact {
                chat_id: self.chat,
                run_id: self.run,
                call_id: guard.request.id,
                label: entry.label.clone(),
            };
            self.repo.save_tool_artifact(&artifact, &full).await?;
            let preview = tool_preview(&full);
            json!({"isError":output.is_error,"content":[{"type":"text","text":preview}]})
        } else {
            value
        };
        guard.success = !output.is_error;
        Ok(result)
    }
}

fn tool_preview(full: &str) -> String {
    let head = &full[..full.floor_char_boundary(10 * 1024)];
    let tail = &full[full.ceil_char_boundary(full.len() - 1024)..];
    format!(
        "{head}\n…\n{tail}\n[Truncated: full tool output ({} KiB) saved to Artifacts]",
        full.len().div_ceil(1024)
    )
}
