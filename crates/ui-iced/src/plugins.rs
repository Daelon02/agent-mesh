use super::*;
use mcp::{
    marketplace::{self, Bundle, Plugin},
    registry::{Page, Registry},
};
use orchestrator::{PluginCatalog, PluginChange as Change, ToolApproval};
use uuid::Uuid;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Plugins,
    Skills,
    Registry,
}
#[derive(Clone)]
pub enum SelectionItem {
    Server(McpServerConfig),
    Skill(SkillRecord),
    Github(MarketplaceFormat),
}
#[derive(Default)]
pub struct State {
    pub section: Section,
    pub catalog: PluginCatalog,
    pub selected: Option<SelectionItem>,
    pub adding: bool,
    pub busy: bool,
    pub feedback: Option<&'static str>,
    pub query: String,
    pub repo: String,
    pub args: String,
    pub env: String,
    pub secrets: HashMap<String, String>,
    pub page: Page,
    pub fetched_query: String,
    pub candidates: Bundle,
    pub plugins: Vec<Plugin>,
    pub focus: Option<(AgentId, Option<ModelId>)>,
    pub models: HashMap<AgentId, Vec<ModelDescriptor>>,
}
#[derive(Clone)]
pub enum Update {
    Saved(Arc<PluginCatalog>),
    Sources(Vec<Plugin>, Arc<PluginCatalog>),
    Candidates(Arc<Bundle>),
    Results(String, Page, bool),
    Models(AgentId, Vec<ModelDescriptor>),
}
#[derive(Clone)]
pub enum Input {
    ClearFocus,
    Load,
    Refresh,
    More,
    Search(String),
    Section(Section),
    Add,
    Local,
    Fetch(Plugin),
    Latest(String),
    Select(Option<SelectionItem>),
    Name(String),
    Address(String),
    Args(String),
    Env(String),
    Transport(bool),
    Bearer,
    Secret(String, String),
    Save,
    Test,
    Repo(String),
    Connect,
    Change(Change),
    Decide(ToolCallId, bool),
    Finished(Result<Update, &'static str>),
    Focus(AgentId, Option<ModelId>),
    Models(AgentId),
}
impl State {
    pub fn config(&self) -> AppResult<McpServerConfig> {
        let Some(SelectionItem::Server(mut cfg)) = self.selected.clone() else {
            return Err(AppError::NotFound("MCP".into()));
        };
        let id = cfg.id;
        if let McpTransport::Stdio {
            args,
            env_secret_keys,
            ..
        } = &mut cfg.transport
        {
            *args = serde_json::from_str(&self.args)
                .map_err(|_| AppError::Validation("Arguments".into()))?;
            *env_secret_keys = self
                .env
                .split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(|k| (k.into(), format!("mcp_{id}_{k}")))
                .collect();
        }
        cfg.validate()?;
        Ok(cfg)
    }
    pub fn select(&mut self, value: Option<SelectionItem>) {
        self.secrets.clear();
        self.adding = false;
        self.feedback = None;
        if let Some(SelectionItem::Server(McpServerConfig {
            transport:
                McpTransport::Stdio {
                    args,
                    env_secret_keys,
                    ..
                },
            ..
        })) = &value
        {
            self.args = serde_json::to_string(args).unwrap_or_default();
            self.env = env_secret_keys
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
        }
        self.selected = value;
    }
    pub fn active(&self, a: AgentId, m: Option<&ModelId>) -> Vec<&str> {
        let c = &self.catalog;
        let applies =
            |id, model: &Option<ModelId>| id == a && (model.is_none() || model.as_ref() == m);
        let servers: HashSet<_> = c
            .bindings
            .iter()
            .filter(|b| applies(b.agent_id, &b.model))
            .map(|b| b.server_id)
            .collect();
        let skills: HashSet<_> = c
            .skill_bindings
            .iter()
            .filter(|b| applies(b.agent_id, &b.model))
            .map(|b| b.skill_id)
            .collect();
        c.servers
            .iter()
            .filter(|s| servers.contains(&s.id))
            .map(|s| s.name.as_str())
            .chain(
                c.skills
                    .iter()
                    .filter(|s| skills.contains(&s.id))
                    .map(|s| s.name.as_str()),
            )
            .collect()
    }
}
fn perform(
    f: impl std::future::Future<Output = AppResult<Update>> + Send + 'static,
    error: &'static str,
) -> Task<Msg> {
    Task::perform(f, move |r| {
        Msg::Plugin(Input::Finished(r.map_err(|_| error)))
    })
}
async fn saved(e: MeshOrchestrator) -> AppResult<Update> {
    Ok(Update::Saved(Arc::new(e.plugins().await?)))
}
async fn refresh_sources(e: MeshOrchestrator) -> AppResult<Update> {
    let cat = e.plugins().await?;
    let mut items = vec![];
    for source in &cat.sources {
        items.extend(marketplace::catalog(source).await?)
    }
    Ok(Update::Sources(items, Arc::new(cat)))
}
impl App {
    pub fn tool_requests(&self) -> Vec<ToolApproval> {
        self.engine
            .as_ref()
            .map(|e| e.mcp().pending())
            .unwrap_or_default()
    }
    pub fn plugin_update(&mut self, input: Input) -> Task<Msg> {
        use Input as I;
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        let s = &mut self.plugins;
        if s.busy
            && !matches!(
                input,
                I::Finished(_) | I::Decide(..) | I::Search(_) | I::Focus(..)
            )
        {
            return Task::none();
        }
        let invalid = "Check the name, URL, command, arguments and environment names.";
        let failed = "Could not save changes. Check the configuration and keyring.";
        let source_error = "Could not load the marketplace. Check owner/repo and format.";
        match input {
            I::Decide(id, allow) => {
                let _ = e.mcp().decide(id, allow);
            }
            I::Finished(result) => {
                s.busy = false;
                s.feedback = None;
                match result {
                    Err(msg) => s.feedback = Some(msg),
                    Ok(Update::Models(id, list)) => {
                        s.models.insert(id, list);
                    }
                    Ok(Update::Saved(cat)) => {
                        s.catalog = Arc::unwrap_or_clone(cat);
                        return self.reload();
                    }
                    Ok(Update::Sources(items, cat)) => {
                        s.plugins = items;
                        s.section = Section::Plugins;
                        s.focus = None;
                        s.query.clear();
                        s.catalog = Arc::unwrap_or_clone(cat);
                        s.select(None);
                    }
                    Ok(Update::Candidates(bundle)) => {
                        s.section = if bundle.servers.is_empty() {
                            Section::Skills
                        } else {
                            Section::Plugins
                        };
                        s.candidates = Arc::unwrap_or_clone(bundle);
                        s.query.clear();
                        let only = match (
                            s.candidates.servers.as_slice(),
                            s.candidates.skills.as_slice(),
                        ) {
                            ([server], []) => Some(SelectionItem::Server(server.clone())),
                            ([], [skill]) => Some(SelectionItem::Skill(skill.clone())),
                            _ => None,
                        };
                        s.select(only);
                        s.focus = None;
                        if s.candidates.skills.is_empty() && s.candidates.servers.is_empty() {
                            s.feedback = Some("No supported servers or skills found.")
                        }
                    }
                    Ok(Update::Results(q, page, more)) => {
                        s.fetched_query = q;
                        if more {
                            s.page.servers.extend(page.servers);
                            s.page.next_cursor = page.next_cursor
                        } else {
                            s.page = page
                        }
                    }
                }
            }
            I::Focus(a, m) => {
                let active = s.active(a, m.as_ref());
                let skills_only = !active.is_empty()
                    && !s
                        .catalog
                        .bindings
                        .iter()
                        .any(|b| b.agent_id == a && (b.model.is_none() || b.model == m));
                s.focus = (!active.is_empty()).then_some((a, m));
                s.section = if skills_only {
                    Section::Skills
                } else {
                    Section::Plugins
                };
                s.query.clear();
                s.select(None);
                self.tab = Tab::Plugins;
                return self.plugin_update(I::Load);
            }
            I::Section(section) => {
                s.section = section;
                s.query.clear();
                s.adding = false;
                s.feedback = None;
                if section == Section::Registry {
                    s.focus = None;
                    return self.plugin_update(I::Refresh);
                }
            }
            I::ClearFocus => s.focus = None,
            I::Search(q) => s.query = q,
            I::Select(v) => s.select(v),
            I::Add => s.adding = !s.adding,
            I::Name(n) => {
                if let Some(SelectionItem::Server(c)) = &mut s.selected {
                    c.name = n
                }
            }
            I::Address(v) => {
                s.secrets.clear();
                if let Some(SelectionItem::Server(c)) = &mut s.selected {
                    match &mut c.transport {
                        McpTransport::Http { url, .. } => *url = v,
                        McpTransport::Stdio { command, .. } => *command = v,
                    }
                }
            }
            I::Args(a) => {
                s.secrets.clear();
                s.args = a
            }
            I::Env(v) => s.env = v,
            I::Secret(k, v) => {
                s.secrets.insert(k, v);
            }
            I::Transport(http) => {
                if let Some(SelectionItem::Server(c)) = &mut s.selected {
                    if http == matches!(c.transport, McpTransport::Http { .. }) {
                        return Task::none();
                    }
                    s.secrets.clear();
                    s.args = "[]".into();
                    s.env.clear();
                    c.transport = if http {
                        McpTransport::Http {
                            url: String::new(),
                            auth_secret_key: None,
                        }
                    } else {
                        McpTransport::Stdio {
                            command: String::new(),
                            args: vec![],
                            env_secret_keys: Default::default(),
                        }
                    }
                }
            }
            I::Bearer => {
                if let Some(SelectionItem::Server(c)) = &mut s.selected {
                    let key = c.secret_key("bearer");
                    if let McpTransport::Http {
                        auth_secret_key, ..
                    } = &mut c.transport
                    {
                        *auth_secret_key = auth_secret_key.is_none().then_some(key);
                        s.secrets.clear()
                    }
                }
            }
            I::Repo(v) => s.repo = v,
            work => {
                s.busy = true;
                s.adding = false;
                s.feedback = None;
                return match work {
                    I::Load => perform(saved(e), failed),
                    I::Models(id) => perform(
                        async move { Ok(Update::Models(id, e.load_cached_models(id).await?)) },
                        failed,
                    ),
                    I::Refresh | I::More if s.section == Section::Registry => {
                        let q = s.query.trim().to_owned();
                        let more = matches!(work, I::More) && s.fetched_query == q;
                        let cursor = s.page.next_cursor.clone().filter(|_| more);
                        perform(
                            async move {
                                let page = Registry::new()?.search(&q, cursor.as_deref()).await?;
                                Ok(Update::Results(q, page, more))
                            },
                            "Could not reach the MCP Registry.",
                        )
                    }
                    I::Refresh => perform(refresh_sources(e), source_error),
                    I::Latest(name) => perform(
                        async move {
                            let servers = Registry::new()?.latest(&name).await?.configs();
                            if servers.is_empty() {
                                return Err(AppError::Validation("transport".into()));
                            }
                            Ok(Update::Candidates(Arc::new(Bundle {
                                servers,
                                skills: vec![],
                            })))
                        },
                        "No compatible HTTP, npm or Python package available.",
                    ),
                    I::Local => perform(
                        async {
                            Ok(Update::Candidates(Arc::new(
                                mcp::import_local::scan_local().await?,
                            )))
                        },
                        "Could not read local configurations.",
                    ),
                    I::Fetch(plugin) => perform(
                        async move {
                            Ok(Update::Candidates(Arc::new(
                                marketplace::load(&plugin).await?,
                            )))
                        },
                        "No supported servers or skills found.",
                    ),
                    I::Connect => {
                        let format = match s.selected {
                            Some(SelectionItem::Github(f)) => f,
                            _ => MarketplaceFormat::ClaudeCode,
                        };
                        let owner_repo = s.repo.trim().to_owned();
                        perform(
                            async move {
                                let created_at = std::time::UNIX_EPOCH
                                    .elapsed()
                                    .map_err(|_| AppError::Validation("clock".into()))?
                                    .as_millis()
                                    as i64;
                                let src = MarketplaceSource {
                                    id: MarketplaceId(Uuid::now_v7()),
                                    owner_repo,
                                    format,
                                    created_at,
                                };
                                let mut items = marketplace::catalog(&src).await?;
                                let catalog = e.plugins().await?;
                                for existing in &catalog.sources {
                                    if existing.owner_repo.eq_ignore_ascii_case(&src.owner_repo)
                                        && existing.format == format
                                    {
                                        continue;
                                    }
                                    items.extend(marketplace::catalog(existing).await?);
                                }
                                if !catalog.sources.iter().any(|x| {
                                    x.owner_repo.eq_ignore_ascii_case(&src.owner_repo)
                                        && x.format == format
                                }) {
                                    e.change_plugin(Change::Marketplace(src)).await?;
                                }
                                Ok(Update::Sources(items, Arc::new(e.plugins().await?)))
                            },
                            source_error,
                        )
                    }
                    I::Save | I::Test => {
                        let Ok(cfg) = s.config() else {
                            s.busy = false;
                            s.feedback = Some(invalid);
                            return Task::none();
                        };
                        let mut secrets = std::mem::take(&mut s.secrets);
                        let test = matches!(work, I::Test);
                        perform(
                            async move {
                                if test {
                                    e.mcp().discover(&cfg).await?;
                                } else {
                                    e.change_plugin(Change::Server(cfg.clone())).await?;
                                    for (_, key) in orchestrator::secret_fields(&cfg) {
                                        if let Some(value) =
                                            secrets.remove(&key).filter(|v| !v.is_empty())
                                        {
                                            e.mcp().save_secret(&cfg, key, value).await?;
                                        }
                                    }
                                }
                                saved(e).await
                            },
                            if test {
                                "Discovery failed. Check the server and credentials."
                            } else {
                                failed
                            },
                        )
                    }
                    I::Change(change) => {
                        let sources = matches!(change, Change::DeleteMarketplace(_));
                        if matches!(change, Change::DeleteSkill(_) | Change::DeleteServer(_)) {
                            s.select(None)
                        }
                        perform(
                            async move {
                                e.change_plugin(change).await?;
                                if sources {
                                    refresh_sources(e).await
                                } else {
                                    saved(e).await
                                }
                            },
                            failed,
                        )
                    }
                    _ => {
                        s.busy = false;
                        Task::none()
                    }
                };
            }
        }
        Task::none()
    }
}
