use super::*;
use orchestrator::ApiServiceStatus;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Clone)]
pub enum Input {
    RefreshSpending,
    Load,
    Spending(
        Uuid,
        Result<(HashMap<ApiServiceId, ApiSpending>, u64), String>,
    ),
    Open,
    Edit(Option<ApiServiceId>),
    Name(String),
    Vendor(ApiVendor),
    Base(String),
    Key(Zeroizing<String>),
    Save,
    Test,
    KeyFailed(ApiServiceConfig, String),
    Finished(
        Result<Vec<ApiServiceStatus>, String>,
        Option<ApiServiceId>,
        bool,
    ),
    Channel,
    AgentVendor(ApiVendor),
    Select(ApiServiceId),
    Model(ModelId),
}

#[derive(Default)]
pub struct State {
    pub profiles: Vec<ApiServiceStatus>,
    pub editing: Option<ApiServiceId>,
    pub name: String,
    pub vendor: Option<ApiVendor>,
    pub base: String,
    pub key: Zeroizing<String>,
    stats_request: Option<Uuid>,
    pub today: Option<u64>,
    pub busy: bool,
}
impl State {
    pub fn vendor(&self) -> ApiVendor {
        self.vendor.unwrap_or(ApiVendor::OpenAi)
    }
    pub fn selected(&self) -> Option<&ApiServiceStatus> {
        self.profiles
            .iter()
            .find(|s| Some(s.config.id) == self.editing)
    }
    pub fn clean(&self) -> bool {
        self.selected().is_some_and(|s| {
            self.key.is_empty()
                && s.config.name == self.name.trim()
                && s.config.vendor == self.vendor()
                && s.config.base_url.as_deref().unwrap_or_default() == self.base.trim()
        })
    }
    pub fn deleted(&mut self, id: ApiServiceId) {
        self.profiles.retain(|p| p.config.id != id);
        if self.editing == Some(id) {
            self.edit(None);
        }
    }
    fn edit(&mut self, id: Option<ApiServiceId>) {
        let profiles = std::mem::take(&mut self.profiles);
        *self = Self {
            profiles,
            stats_request: self.stats_request,
            today: self.today,
            ..Self::default()
        };
        if let Some(s) = self.profiles.iter().find(|s| Some(s.config.id) == id) {
            self.editing = id;
            self.name.clone_from(&s.config.name);
            self.vendor = Some(s.config.vendor);
            self.base = s.config.base_url.clone().unwrap_or_default();
        }
    }
    fn config(&self) -> AppResult<ApiServiceConfig> {
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| AppError::Validation("Invalid system clock".into()))?
            .as_millis() as i64;
        if self.base.contains(char::is_control) {
            return Err(AppError::Validation("Invalid API base URL".into()));
        }
        let base = self.base.trim();
        let cfg = ApiServiceConfig {
            id: self.editing.unwrap_or_else(|| ApiServiceId(Uuid::now_v7())),
            name: self.name.trim().into(),
            vendor: self.vendor(),
            base_url: (!base.is_empty()).then(|| base.into()),
            created_at: self.selected().map_or(created_at, |s| s.config.created_at),
        };
        cfg.validate()?;
        if !self.key.is_empty()
            && (cfg.name.contains(self.key.as_str()) || base.contains(self.key.as_str()))
        {
            return Err(AppError::Validation(
                "Invalid API service name or URL".into(),
            ));
        }
        Ok(cfg)
    }
}

impl App {
    pub fn refresh_spending(&mut self) -> Task<Msg> {
        if self.tab != Tab::Settings || self.settings.section != settings::Section::Api {
            return Task::none();
        }
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let request = Uuid::now_v7();
        self.api.stats_request = Some(request);
        Task::perform(
            async move {
                Ok((
                    engine.api_spending().await.map_err(error)?,
                    engine
                        .api_budget_status(None)
                        .await
                        .map_err(error)?
                        .spent_nanos,
                ))
            },
            move |r| Msg::Api(Input::Spending(request, r)),
        )
    }
    pub fn api_update(&mut self, input: Input) -> Task<Msg> {
        use Input::*;
        let state = &mut self.api;
        match input {
            RefreshSpending => return self.refresh_spending(),
            Open => {
                self.form = None;
                self.settings.section = settings::Section::Api;
                return self.dispatch(Msg::Tab(Tab::Settings));
            }
            Channel | AgentVendor(_) | Select(_) | Model(_) => {
                if let Some(f) = &mut self.form {
                    if matches!(input, Channel) && f.channel == AuthChannel::ApiKey {
                        return Task::none();
                    }
                    f.channel = AuthChannel::ApiKey;
                    match input {
                        AgentVendor(v) => {
                            if f.provider == v.provider() {
                                return Task::none();
                            }
                            f.provider = v.provider();
                            f.api_service = None;
                            f.api_model = None;
                        }
                        Model(id) => f.api_model = Some(id),
                        Select(id) => {
                            f.api_service = Some(id);
                            f.api_model = None;
                        }
                        _ => {
                            f.api_service = None;
                            f.api_model = None;
                            if f.provider == ProviderKind::Antigravity {
                                f.provider = ProviderKind::ChatGpt
                            }
                        }
                    }
                }
            }
            Spending(id, reply) => {
                if state.stats_request == Some(id) {
                    state.stats_request = None;
                    match reply {
                        Ok((stats, today)) => {
                            state.today = Some(today);
                            for p in &mut state.profiles {
                                p.spending = stats.get(&p.config.id).copied().unwrap_or_default()
                            }
                        }
                        Err(e) => self.notice = Some((e, true)),
                    }
                }
            }
            KeyFailed(config, message) => {
                // Metadata was saved before the keyring failed. Retain the ID
                // for a retry, and discard any stale status from the old URL.
                state.busy = false;
                let id = config.id;
                let spending = state.selected().map(|p| p.spending).unwrap_or_default();
                state.profiles.retain(|p| p.config.id != id);
                state.profiles.push(ApiServiceStatus {
                    config,
                    spending,
                    configured: false,
                    models: Vec::new(),
                });
                state.edit(Some(id));
                self.notice = Some((message, true));
                return self.reload();
            }
            Finished(result, id, modified) => {
                state.busy = false;
                match result {
                    Ok(list) => {
                        state.profiles = list;
                        if modified {
                            state.edit(id);
                            return Task::batch([self.reload(), self.refresh_spending()]);
                        }
                        return self.refresh_spending();
                    }
                    Err(e) => self.notice = Some((e, true)),
                }
            }
            _ if state.busy => {}
            Name(s) => state.name = s,
            Base(s) => {
                if s != state.base {
                    state.key = Default::default()
                }
                state.base = s
            }
            Vendor(v) => {
                if v != state.vendor() {
                    state.key = Default::default()
                }
                state.vendor = Some(v)
            }
            Key(key) => state.key = key,
            Edit(id) => {
                self.notice = None;
                state.edit(id)
            }
            Load | Test | Save => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                let cfg = if matches!(input, Save) {
                    match state.config() {
                        Ok(cfg) => Some(cfg),
                        Err(e) => {
                            self.notice = Some((error(e), true));
                            return Task::none();
                        }
                    }
                } else {
                    None
                };
                if matches!(input, Test) && !state.clean() {
                    return Task::none();
                }
                let id = state.editing;
                let key = std::mem::take(&mut state.key);
                let test = matches!(input, Test);
                let updated = cfg.as_ref().map(|c| c.id).or(id);
                let modified = test || cfg.is_some();
                state.busy = true;
                self.notice = None;
                return Task::perform(
                    async move {
                        if let Some(config) = cfg {
                            if let Err(err) = engine.save_api_service(&config).await {
                                return Finished(Err(error(err)), id, false);
                            }
                            if !key.is_empty() {
                                if let Err(err) = engine.set_api_key(&config, &key).await {
                                    return KeyFailed(config, error(err));
                                }
                            }
                        } else if let Some(id) = id.filter(|_| test) {
                            if let Err(err) = engine.test_api_service(id).await {
                                return Finished(Err(error(err)), Some(id), false);
                            }
                        }
                        drop(key);
                        Finished(
                            engine.list_api_services().await.map_err(error),
                            updated,
                            modified,
                        )
                    },
                    Msg::Api,
                );
            }
        }
        Task::none()
    }
}
