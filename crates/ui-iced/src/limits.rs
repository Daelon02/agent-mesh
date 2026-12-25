//! Account-level usage, independent of the active chat and of popover visibility.
use super::*;
use providers::usage::Usage;
use std::time::{Duration, Instant};
use uuid::Uuid;

const REOPEN_TTL: Duration = Duration::from_secs(60);

pub use providers::usage::Source;

fn agent_source(a: &AgentConfig) -> Option<Source> {
    if a.node_target != NodeTarget::Local || a.auth_mode.channel() == AuthChannel::ApiKey {
        return None;
    }
    match (a.provider_kind, &a.auth_mode) {
        (ProviderKind::ChatGpt, _) => Some(Source::Codex),
        (
            ProviderKind::Gemini,
            AuthMode::Subscription {
                session: SessionState::Ready,
            },
        )
        | (ProviderKind::Antigravity, AuthMode::LocalDesktop { .. }) => Some(Source::Antigravity),
        (
            ProviderKind::ClaudeDesktop,
            AuthMode::Subscription {
                session: SessionState::Ready,
            }
            | AuthMode::LocalDesktop {
                endpoint: Some(_), ..
            },
        ) => Some(Source::Claude),
        _ => None,
    }
}

#[derive(Clone)]
pub enum Input {
    Open(Source),
    Refresh,
    Loaded(Source, Uuid, Result<Arc<Usage>, &'static str>),
    Manage,
    Plan(Source),
    BrowserFailed,
    Close,
}

struct Fetch {
    key: Uuid,
    _handle: iced::task::Handle,
    queued: bool,
}

pub struct Entry {
    agent: Option<AgentId>,
    bridge: bool,
    pub result: Option<Result<Arc<Usage>, &'static str>>,
    updated: Option<Instant>,
    fetch: Option<Fetch>,
}

impl Entry {
    pub fn loading(&self) -> bool {
        self.fetch.is_some()
    }

    pub fn fraction(&self) -> Option<f32> {
        self.result
            .as_ref()?
            .as_ref()
            .ok()?
            .limits
            .iter()
            .filter_map(|row| row.left.fraction())
            .reduce(f32::min)
    }

    fn visible(&self) -> bool {
        // Desktop connections have no persisted login state. Require a real
        // response from their optional /usage endpoint before advertising it.
        !self.bridge || matches!(&self.result, Some(Ok(report)) if !report.empty())
    }
}

#[derive(Default)]
pub struct Limits {
    pub panel: Option<Source>,
    entries: HashMap<Source, Entry>,
}

impl Limits {
    #[cfg(test)]
    pub fn request_id(&self, source: Source) -> AppResult<Uuid> {
        self.entries
            .get(&source)
            .and_then(|e| e.fetch.as_ref())
            .map(|f| f.key)
            .ok_or_else(|| AppError::NotFound(source.name().into()))
    }

    pub fn sources(&self) -> impl Iterator<Item = (Source, &Entry)> {
        Source::ALL.into_iter().filter_map(|s| {
            let entry = self.entries.get(&s)?;
            (entry.visible() || self.panel == Some(s)).then_some((s, entry))
        })
    }

    fn fetch(&mut self, engine: &MeshOrchestrator, source: Source) -> Task<Msg> {
        let Some(entry) = self.entries.get_mut(&source) else {
            return Task::none();
        };
        if let Some(fetch) = &mut entry.fetch {
            // A reply during a slow read must trigger a fresh sample after it.
            fetch.queued = true;
            return Task::none();
        }
        let key = Uuid::now_v7();
        let agent = entry.agent;
        let engine = engine.clone();
        let (task, handle) = Task::perform(
            async move {
                let result = match agent {
                    None => providers::subscription::codex_usage().await,
                    Some(id) => engine.agent_usage(id).await,
                };
                result.map(Arc::new).map_err(|error| match (source, error) {
                    (Source::Codex, _) => "Check that Codex is installed and signed in.",
                    (_, AppError::Auth(_)) => "Sign in with Login to check your limits.",
                    _ => "Usage unavailable. Try Refresh or check the provider page.",
                })
            },
            move |r| Msg::Limits(Input::Loaded(source, key, r)),
        )
        .abortable();
        entry.fetch = Some(Fetch {
            key,
            _handle: handle.abort_on_drop(),
            queued: false,
        });
        task
    }

    fn sync(&mut self, engine: &MeshOrchestrator, old: &Data, data: &Data) -> Task<Msg> {
        // One OS subscription per CLI, shared across agents and projects.
        // Prefer the signed-in CLI, then the selected desktop endpoint.
        let mut tasks = Vec::new();
        for source in Source::ALL {
            let agent = if source == Source::Codex {
                None
            } else {
                let candidate = data
                    .graph
                    .nodes
                    .iter()
                    .map(|n| &n.agent)
                    .filter(|a| agent_source(a) == Some(source))
                    .min_by_key(|a| {
                        let bridge = a.auth_mode.channel() == AuthChannel::LocalDesktop;
                        (bridge, bridge && Some(a.id) != data.selection.agent, a.id.0)
                    });
                let Some(agent) = candidate else {
                    self.entries.remove(&source);
                    if self.panel == Some(source) {
                        self.panel = None;
                    }
                    continue;
                };
                Some(agent)
            };
            let id = agent.map(|a| a.id);
            if self
                .entries
                .get(&source)
                .is_some_and(|entry| entry.agent == id)
                && agent.is_none_or(|a| old.agent(a.id).is_some_and(|p| p.auth_mode == a.auth_mode))
            {
                continue;
            }
            self.entries.insert(
                source,
                Entry {
                    agent: id,
                    bridge: agent
                        .is_some_and(|a| a.auth_mode.channel() == AuthChannel::LocalDesktop),
                    result: None,
                    updated: None,
                    fetch: None,
                },
            );
            tasks.push(self.fetch(engine, source));
        }
        Task::batch(tasks)
    }
}

impl App {
    pub fn sync_limits(&mut self, data: &Data) -> Task<Msg> {
        let Some(engine) = &self.engine else {
            return Task::none();
        };
        self.limits.sync(engine, &self.feed.data, data)
    }

    pub fn refresh_limits(&mut self, agent: Option<AgentId>) -> Task<Msg> {
        let Some(engine) = &self.engine else {
            return Task::none();
        };
        if let Some(id) = agent {
            return match self.feed.data.agent(id).and_then(agent_source) {
                Some(source) => self.limits.fetch(engine, source),
                None => Task::none(),
            };
        }
        Task::batch(Source::ALL.map(|s| self.limits.fetch(engine, s)))
    }

    pub fn limits_update(&mut self, input: Input) -> Task<Msg> {
        let Some(engine) = &self.engine else {
            return Task::none();
        };
        match input {
            Input::Open(source) => {
                if self.viewer.is_some()
                    || self.form.is_some()
                    || self.picker.is_some()
                    || self.tab != Tab::Chats
                {
                    return Task::none();
                }
                let Some(entry) = self.limits.entries.get(&source) else {
                    return Task::none();
                };
                self.limits.panel = Some(source);
                if !entry.loading() && entry.updated.is_none_or(|t| t.elapsed() >= REOPEN_TTL) {
                    return self.limits.fetch(engine, source);
                }
            }
            Input::Refresh => {
                if let Some(source) = self.limits.panel {
                    return self.limits.fetch(engine, source);
                }
            }
            Input::Loaded(source, key, result) => {
                let Some(entry) = self.limits.entries.get_mut(&source) else {
                    return Task::none();
                };
                if entry.fetch.as_ref().is_none_or(|f| f.key != key) {
                    return Task::none();
                }
                let queued = entry.fetch.take().is_some_and(|f| f.queued);
                entry.updated = result.is_ok().then(Instant::now);
                entry.result = Some(result);
                if queued {
                    return self.limits.fetch(engine, source);
                }
            }
            Input::Manage => {
                if let Some(source) = self.limits.panel.take() {
                    return self.limits_update(Input::Plan(source));
                }
            }
            Input::Plan(source) => {
                return Task::perform(providers::usage::manage(source), |r| r).then(|result| {
                    if result.is_err() {
                        Task::done(Msg::Limits(Input::BrowserFailed))
                    } else {
                        Task::none()
                    }
                });
            }
            Input::BrowserFailed => {
                self.notice = Some(("Cannot open the usage page.".into(), true))
            }
            Input::Close => self.limits.panel = None,
        }
        Task::none()
    }
}
