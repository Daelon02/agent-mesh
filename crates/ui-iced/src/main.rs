#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[macro_use]
mod i18n;
mod actions;
mod api;
mod artifact;
mod attachments;
mod composer;
mod context;
mod data;
mod drafts;
mod gates;
mod graph;
mod icons;
mod import;
mod kb;
mod limits;
mod memory;
mod mission;
mod palette;
mod plugins;
mod remote;
mod settings;
#[cfg(test)]
mod tests;
mod updates;
mod view;
mod viewer;

use actions::{Action, Dialog, Effect, Form};
use core_domain::*;
use data::{Data, Diagnostics, Feed, Placement, Selection};
use i18n::Translate;
use iced::{Point, Size, Subscription, Task};
use orchestrator::{Entity, GraphScope, MeshOrchestrator, OrchestratorEvent as Event};
use providers::LoginStage;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::broadcast::error::RecvError;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = data::data_dir()?;
    let _logs = telemetry::init(&dir.join("logs"))?;
    tracing::info!("Starting Agent Mesh");
    iced::application(move || App::boot(dir.clone()), App::update, App::view)
        .title("Agent Mesh")
        .theme(|app: &App| view::theme(app.settings.values.theme_preset))
        .scale_factor(|app| app.settings.scale() as f32)
        .subscription(App::subscription)
        .window(iced::window::Settings {
            icon: icons::window_icon(),
            size: Size::new(1320., 840.),
            min_size: Some(Size::new(1060., 690.)),
            position: iced::window::Position::Centered,
            exit_on_close_request: false,
            ..Default::default()
        })
        .antialiasing(true)
        .run()?;
    Ok(())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Chats,
    Inbox,
    Graph,
    Logs,
    Plugins,
    Knowledge,
    Settings,
}
#[derive(Clone)]
enum Msg {
    Api(api::Input),
    Update(updates::Input),
    Kb(kb::Input),
    Plugin(plugins::Input),
    CloseRequested(iced::window::Id),
    SaveDrafts,
    DraftsSaved(Vec<drafts::Failure>),
    KeepLocal(ChatId),
    UseShared(ChatId),
    Ready(Result<(MeshOrchestrator, AppSettings), String>),
    Retry,
    Loaded(Result<Arc<Data>, String>),
    Event(Option<Event>),
    Tick,
    Import(import::Input),
    Done(Result<Effect, String>, bool, Arc<[ChatId]>),
    LoginDone(AgentId, Result<Effect, String>),
    CancelLogin(AgentId),
    Run(Action),
    Tab(Tab),
    CloseNotice,
    Select(Selection),
    ChooseAgent(AgentId),
    ChooseChat(ChatId),
    Options(ChatId, iced::widget::Id),
    GroupOptions(ChatGroup, iced::widget::Id),
    MoveGroup(ChatGroup, Placement),
    DropChat(ChatId, ChatChange),
    ScrollChats(f32),
    SearchChats(Option<String>),
    ChatFilter(ChatFilter),
    CheckDraft(ChatId, bool),
    ReviewDrafts(drafts::Scope),
    Expand(ChatGroup, bool),
    Settings(settings::Input),
    Remote(remote::Input),
    ChooseGroup(ChatGroup),
    Pin(ChatId, bool),
    SetModel(ChatId, Option<ModelId>),
    ModelSaved(ChatId, Result<(), String>),
    Split(Option<ChatId>),
    Edit(ChatId, iced::widget::text_editor::Action),
    ReadPaste(ChatId),
    Paste(ChatId, String),
    AgentOptions(AgentId, iced::widget::Id),
    ShowAgent(AgentId, iced::Rectangle),
    ToggleSteps(MessageId),
    CopyCode(Arc<str>),
    FindChats,
    Palette(palette::Input),
    Command(palette::Command),
    Filter(mission::Filter),
    GraphPanel(mission::Panel),
    Artifact(artifact::Input),
    Context(context::Input),
    Attach(attachments::Input),
    Viewer(viewer::Input),
    Limits(limits::Input),
    Earlier(ChatId),
    Send(ChatId),
    ConfirmHandoff(ChatId, MessageId, EdgeId),
    Mention(ChatId, String),
    Inspect(ChatId, view::InspectorTab),
    ToggleInspector(ChatId),
    Copy(Arc<ChatMessage>),
    Open(Dialog),
    Close,
    Name(String),
    Provider(ProviderKind),
    Endpoint(String),
    System(iced::widget::text_editor::Action),
    Save,
    Scope(GraphScope),
    Camera(Option<graph::Camera>),
    Move(AgentId, Point),
    Node(AgentId),
    EditEdge(Option<EdgeId>),
    Source(AgentId),
    Target(AgentId),
    Mode(EdgeMode),
    Format(HandoffFormat),
    Gate(gates::Input),
    Policy(FanInPolicy),
    Memory(memory::Input),
    Hops(String),
    Template(String),
    SaveEdge,
    Logs(&'static str, usize),
    LogResult(u64, Result<Arc<String>, String>),
}
impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent Mesh event")
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ChatFilter {
    #[default]
    All,
    Drafts,
}

#[derive(Default)]
struct Navigation {
    filter: ChatFilter,
    checked_drafts: HashSet<ChatId>,
    search: Option<String>,
    expanded: HashMap<ChatGroup, bool>,
    remembered: HashMap<AgentId, ChatId>,
    saving_models: HashSet<ChatId>,
}
struct LoginAttempt {
    stage: LoginStage,
    handle: iced::task::Handle,
}
struct App {
    nav: Navigation,
    context: context::State,
    memory: Option<memory::Editor>,
    inspector: Option<(ChatId, view::InspectorTab)>,
    mission: mission::Mission,
    palette: Option<palette::Palette>,
    path: PathBuf,
    api: api::State,
    kb: kb::State,
    plugins: plugins::State,
    engine: Option<MeshOrchestrator>,
    tab: Tab,
    feed: Feed,
    selection: Selection,
    loading: bool,
    dirty: bool,
    agent_menu: Option<(AgentId, iced::Rectangle)>,
    attachments: attachments::Attachments,
    viewer: Option<viewer::Viewer>,
    artifact: Option<artifact::Preview>,
    exporting: bool,
    limits: limits::Limits,
    history_pages: HashMap<ChatId, usize>,
    busy_composers: HashSet<ChatId>,
    autosave: drafts::Autosave,
    signing_in: HashMap<AgentId, LoginAttempt>,
    form: Option<Form>,
    picker: Option<import::Picker>,
    saving: bool,
    notice: Option<(String, bool)>,
    graph: graph::Graph,
    file: &'static str,
    limit: usize,
    log_revision: u64,
    diagnostics: Arc<Diagnostics>,
    log_lines: Arc<String>,
    settings: settings::State,
    updates: updates::State,
    remote: remote::State,
}
fn error(err: AppError) -> String {
    tracing::warn!("Application action failed");
    match err {
        AppError::Graph(reason) => format!("Connection rejected · {reason}"),
        AppError::Storage(_) => {
            "Cannot save or read local data. Check the configured paths and endpoint.".into()
        }
        AppError::Io(_) => "Cannot access a local file or program.".into(),
        other => other.to_string(),
    }
}
impl App {
    fn language(&self) -> UiLanguage {
        self.settings.values.ui_language
    }

    fn boot(path: PathBuf) -> (Self, Task<Msg>) {
        let app = Self {
            nav: Navigation::default(),
            context: Default::default(),
            memory: None,
            inspector: None,
            mission: Default::default(),
            palette: None,
            path,
            api: api::State::default(),
            updates: updates::State::default(),
            kb: Default::default(),
            plugins: plugins::State::default(),
            engine: None,
            tab: Tab::Chats,
            feed: Feed::default(),
            selection: Selection::default(),
            loading: false,
            dirty: false,
            agent_menu: None,
            attachments: Default::default(),
            viewer: None,
            artifact: None,
            exporting: false,
            limits: Default::default(),
            history_pages: HashMap::new(),
            busy_composers: HashSet::new(),
            autosave: Default::default(),
            signing_in: HashMap::new(),
            form: None,
            picker: None,
            saving: false,
            notice: None,
            graph: graph::Graph::default(),
            file: "info.log",
            limit: 100,
            log_revision: 0,
            diagnostics: Arc::default(),
            log_lines: Arc::default(),
            settings: settings::State::new(AppSettings::default()),
            remote: remote::State::new(RemoteControlSettings::default()),
        };
        let task = app.init();
        (app, task)
    }
    fn init(&self) -> Task<Msg> {
        let dir = self.path.clone();
        Task::perform(
            async move {
                let engine = data::connect(&dir).await.map_err(error)?;
                let settings = engine.load_settings().await.map_err(error)?;
                Ok((engine, settings))
            },
            Msg::Ready,
        )
    }
    fn subscription(&self) -> Subscription<Msg> {
        let close = iced::window::close_requests().map(Msg::CloseRequested);
        let Some(engine) = &self.engine else {
            return close;
        };
        let events = iced::advanced::subscription::from_recipe(MeshEvents(engine.clone()));
        let events = Subscription::batch([events, close, self.autosave.subscription()]);
        // Refresh across the UTC day boundary even if no runs finish.
        let events = if self.tab == Tab::Settings && self.settings.section == settings::Section::Api
        {
            Subscription::batch([
                events,
                iced::time::every(std::time::Duration::from_secs(60))
                    .map(|_| Msg::Api(api::Input::RefreshSpending)),
            ])
        } else {
            events
        };
        let events = if self.remote_visible() && self.remote.running().is_some() {
            Subscription::batch([
                events,
                iced::time::every(std::time::Duration::from_secs(1))
                    .map(|_| Msg::Remote(remote::Input::Tick)),
            ])
        } else {
            events
        };
        let events = if self.agent_menu.is_some()
            || matches!(
                self.form.as_ref().map(|f| &f.dialog),
                Some(Dialog::Organize(..) | Dialog::GroupOptions(..))
            ) {
            Subscription::batch([
                events,
                iced::event::listen_with(|event, _, _| match event {
                    iced::Event::Window(
                        iced::window::Event::Unfocused | iced::window::Event::Resized(_),
                    ) => Some(Msg::Close),
                    _ => None,
                }),
            ])
        } else {
            events
        };
        let events = if self.limits.panel.is_some() {
            Subscription::batch([events, view::limits::subscription()])
        } else if self.artifact.is_some() {
            Subscription::batch([events, composer::escape()])
        } else if self.viewer.is_some() {
            Subscription::batch([events, viewer::subscription()])
        } else if self.palette.is_some() {
            Subscription::batch([events, composer::shortcuts(true)])
        } else if self.form.is_none() && self.picker.is_none() && self.agent_menu.is_none() {
            let keys = composer::shortcuts(false);
            if self.tab == Tab::Chats {
                Subscription::batch([events, iced::event::listen_with(attachments::event), keys])
            } else {
                Subscription::batch([events, keys])
            }
        } else {
            Subscription::batch([events, composer::escape()])
        };
        if let Some(interval) = self.feed.interval().filter(|_| self.tab == Tab::Chats) {
            Subscription::batch([events, iced::time::every(interval).map(|_| Msg::Tick)])
        } else {
            events
        }
    }
    // One read at a time. If another change arrives, discard the stale result
    // and coalesce all intervening changes into one new snapshot.
    fn reload(&mut self) -> Task<Msg> {
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        if self.loading {
            self.dirty = true;
            return Task::none();
        }
        self.loading = true;
        let s = self.selection;
        let editors = self
            .feed
            .editors
            .keys()
            .map(|&id| (id, self.autosave.revision(id)))
            .collect();
        Task::perform(
            async move {
                Data::load_except(&e, s, &editors)
                    .await
                    .map(Arc::new)
                    .map_err(error)
            },
            Msg::Loaded,
        )
    }
    fn run(&mut self, action: Action, dialog: bool) -> Task<Msg> {
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        let path = self.path.clone();
        let lang = self.language();
        if let Action::Login(id) = action {
            if self.signing_in.contains_key(&id) {
                return Task::none();
            }
            let provider = self.feed.data.agent(id).map(|a| a.provider_kind);
            let stage = match provider {
                Some(ProviderKind::Gemini | ProviderKind::ClaudeDesktop) => {
                    LoginStage::CheckingClient
                }
                _ => LoginStage::Browser,
            };
            let message= match provider {
                Some(ProviderKind::Gemini)=> "Choose your personal Google plan in Antigravity. Avoid pay-as-you-go billing.",
                Some(ProviderKind::ClaudeDesktop)=> "Claude Free does not include Claude Code. If you see “Choose a plan”, cancel here and use an account with Pro, Max or Ultra.",
                _=>"Complete sign-in in your browser…"
            };
            self.notice = Some((message.into(), false));
            let (task, handle) = Task::perform(
                async move { action.run(e, path, lang).await.map_err(error) },
                move |r| Msg::LoginDone(id, r),
            )
            .abortable();
            self.signing_in.insert(id, LoginAttempt { stage, handle });
            return task;
        }
        let composers: Arc<[ChatId]> = match &action {
            Action::Send(id, ..) | Action::Handoff(id, ..) => Arc::from([*id]),
            Action::DiscardDrafts(ids) => {
                // Reserve the entire batch or none, so a busy chat cannot
                // leave unrelated editors locked or cause a partial deletion.
                if ids.iter().any(|id| {
                    self.busy_composers.contains(id)
                        || self
                            .attachments
                            .drafts
                            .get(id)
                            .is_some_and(|d| d.loading > 0)
                }) {
                    self.notice = Some((
                        "Wait for sending or attachment loading to finish.".into(),
                        true,
                    ));
                    return Task::none();
                }
                self.busy_composers.extend(ids.iter().copied());
                Arc::clone(ids)
            }
            _ => Arc::default(),
        };
        self.notice = None;
        if dialog {
            self.saving = true;
        }
        let pending = composers
            .first()
            .and_then(|_| self.autosave.before_commit());
        let versions = composers
            .iter()
            .map(|&id| (id, self.autosave.revision(id)))
            .collect::<HashMap<_, _>>();
        Task::perform(
            async move {
                if let Some(write) = pending {
                    if write
                        .await
                        .iter()
                        .any(|issue| versions.contains_key(&issue.id))
                    {
                        return Err("Draft changed on another device.".into());
                    }
                }
                action
                    .run_checked(e, path, lang, &versions)
                    .await
                    .map_err(error)
            },
            move |r| Msg::Done(r, dialog, Arc::clone(&composers)),
        )
    }
    fn logs(&mut self) -> Task<Msg> {
        self.log_revision += 1;
        let rev = self.log_revision;
        Task::perform(
            data::log_tail(self.path.clone(), self.file, self.limit),
            move |r| Msg::LogResult(rev, r.map(Arc::new).map_err(error)),
        )
    }
    fn select(&mut self, s: Selection) -> Task<Msg> {
        if self.selection.project != s.project {
            self.graph = graph::Graph::default();
            self.graph
                .set_default(self.settings.values.default_edge_mode);
        }
        self.selection = s;
        self.tab = Tab::Chats;
        self.reload()
    }
    fn update(&mut self, msg: Msg) -> Task<Msg> {
        let edited = match &msg {
            Msg::Edit(id, iced::widget::text_editor::Action::Edit(_))
            | Msg::Attach(attachments::Input::Remove(id, _)) => Some(*id),
            _ => None,
        };
        let mut task = self.dispatch(msg);
        if self.tab != Tab::Settings || self.settings.section != settings::Section::Api {
            self.api.key = Default::default();
        }
        if !self.remote_visible() && self.remote.qr.is_some() {
            task = Task::batch([task, self.remote_update(remote::Input::ToggleQr)]);
        }
        if let Some(id) = edited {
            task = Task::batch([task, self.schedule_rag(id)]);
            if self.nav.checked_drafts.contains(&id) && self.draft_preview(id).is_none() {
                self.nav.checked_drafts.remove(&id);
            }
        }
        self.mission.mark_visible(self.tab, self.selection);
        self.finish_close(task)
    }

    fn dispatch(&mut self, msg: Msg) -> Task<Msg> {
        if matches!(
            msg,
            Msg::Run(_) | Msg::Open(_) | Msg::Close | Msg::Tab(_) | Msg::CancelLogin(_)
        ) {
            self.agent_menu = None;
        }
        match msg {
            Msg::Context(input) => return self.context_update(input),
            Msg::Update(input) => return self.updates.apply(input),
            Msg::Api(input) => return self.api_update(input),
            Msg::Kb(input) => return self.kb_update(input),
            Msg::Plugin(input) => return self.plugin_update(input),
            Msg::CloseRequested(id) => self.autosave.close(id),
            Msg::SaveDrafts => return self.save_drafts(),
            Msg::DraftsSaved(failed) => return self.drafts_saved(failed),
            Msg::KeepLocal(id) => return self.resolve_draft(id, true),
            Msg::UseShared(id) => return self.resolve_draft(id, false),
            Msg::Event(Some(Event::DraftChanged { chat_id, revision })) => {
                if self.autosave.revision(chat_id) < revision
                    && !self.busy_composers.contains(&chat_id)
                {
                    return self.reload();
                }
            }
            Msg::Ready(Ok((e, settings))) => {
                self.graph.set_default(settings.default_edge_mode);
                let mode = settings.remote_control.mode;
                self.remote = remote::State::new(settings.remote_control);
                self.settings = settings::State::new(settings);
                self.engine = Some(e);
                let updates = if self.settings.values.update_check == UpdateCheck::OnStartup {
                    self.updates.apply(updates::Input::Check)
                } else {
                    Task::none()
                };
                let remote = if mode != RemoteAccessMode::Disabled {
                    self.remote_update(remote::Input::Apply)
                } else {
                    Task::none()
                };
                return Task::batch([
                    self.reload(),
                    updates,
                    remote,
                    self.api_update(api::Input::Load),
                    self.plugin_update(plugins::Input::Load),
                ]);
            }
            Msg::Retry => {
                self.autosave.retry();
                self.notice = None;
                return if self.engine.is_some() {
                    self.reload()
                } else {
                    self.init()
                };
            }
            Msg::Ready(Err(e)) => self.notice = Some((e, true)),
            Msg::Loaded(result) => {
                self.loading = false;
                if std::mem::take(&mut self.dirty) {
                    return self.reload();
                }
                match result {
                    Ok(data) => {
                        self.nav.remembered.retain(|agent, chat| {
                            data.chat(*chat).is_some_and(|c| c.agent_id == *agent)
                        });
                        self.settings
                            .health
                            .retain(|id, _| data.agent(*id).is_some());
                        self.agent_menu =
                            self.agent_menu.filter(|(id, _)| data.agent(*id).is_some());
                        self.attachments
                            .drafts
                            .retain(|id, _| data.chat(*id).is_some());
                        self.history_pages
                            .retain(|chat, _| data.history.contains_key(chat));
                        if let (Some(agent), Some(chat)) =
                            (data.selection.agent, data.selection.chat)
                        {
                            self.nav.remembered.insert(agent, chat);
                            let old = &self.feed.data;
                            if old.selection.chat != Some(chat)
                                || old.prefs.get(&chat).map(|p| &p.group)
                                    != data.prefs.get(&chat).map(|p| &p.group)
                            {
                                if let Some(group) = data
                                    .groups
                                    .iter()
                                    .find(|g| g.rows.iter().any(|&i| data.chats[i].id == chat))
                                {
                                    self.nav.expanded.insert(group.key.clone(), true);
                                }
                            }
                        }
                        let limits = self.sync_limits(&data);
                        self.mission
                            .unread
                            .retain(|chat, _| data.chat(*chat).is_some());
                        if let Some(menu) = &mut self.palette {
                            menu.refresh(&data, self.settings.values.ui_language);
                        }
                        self.selection = data.selection;
                        if let Some((id, tab)) = self.inspector {
                            if self.selection.split != Some(id) {
                                self.inspector = self.selection.chat.map(|id| (id, tab));
                            }
                        }
                        self.graph.sync(&data);
                        let mut data = Arc::unwrap_or_clone(data);
                        self.restore_drafts(&mut data);
                        self.feed.replace(data);
                        if !self.nav.checked_drafts.is_empty() {
                            let current = self.sidebar_drafts();
                            self.nav
                                .checked_drafts
                                .retain(|id| current.contains_key(id));
                        }
                        self.context.retain(&self.feed.data);
                        let estimates: Vec<_> = [self.selection.chat, self.selection.split]
                            .into_iter()
                            .flatten()
                            .map(|id| self.schedule_rag(id))
                            .collect();
                        return Task::batch(estimates.into_iter().chain([limits]));
                    }
                    Err(e) => self.notice = Some((e, true)),
                }
            }
            Msg::Import(input) => return self.import_update(input),
            Msg::Tick => self.feed.tick(),
            Msg::Event(Some(Event::LoginProgress { agent_id, stage })) => {
                if let Some(current) = self.signing_in.get_mut(&agent_id) {
                    current.stage = stage;
                }
            }
            Msg::Event(event) => {
                if let Some(Event::ModelsUpdated { agent_id, models }) = &event {
                    if let Some(AuthMode::ApiKey { secret_key_name }) =
                        self.feed.data.agent(*agent_id).map(|a| &a.auth_mode)
                    {
                        if let Some(profile) = self
                            .api
                            .profiles
                            .iter_mut()
                            .find(|p| p.config.secret_key() == *secret_key_name)
                        {
                            profile.models = models.to_vec();
                        }
                    }
                }
                // Completed follows the assistant commit and identifies the
                // responding agent even for a newly routed, off-screen chat.
                let usage = match &event {
                    Some(Event::RunStateChanged {
                        agent_id,
                        state: RunState::Completed,
                        ..
                    }) => Task::batch([
                        self.refresh_limits(Some(*agent_id)),
                        self.refresh_spending(),
                    ]),
                    Some(Event::ChatCompacted { .. } | Event::ApiSpendChanged) => {
                        self.refresh_spending()
                    }
                    None => Task::batch([self.refresh_limits(None), self.refresh_spending()]),
                    _ => Task::none(),
                };
                match &event {
                    Some(Event::ApiBudgetWarning { .. }) => {
                        self.notice = Some(("Daily API warning threshold reached".into(), false))
                    }
                    Some(Event::RoutingFailed { .. }) => {
                        self.notice = Some((
                            "Delivery failed. Check the connection and destination.".into(),
                            true,
                        ))
                    }
                    Some(Event::RunStateChanged {
                        state: RunState::Failed { message },
                        ..
                    }) => self.notice = Some((message.to_owned(), true)),
                    None => {
                        self.notice = Some((
                            "Missed events. Reloading conversations and graph…".into(),
                            false,
                        ))
                    }
                    _ => {}
                }
                self.mission.observe(event.as_ref());
                if self.feed.apply(event) {
                    return Task::batch([self.reload(), usage]);
                }
                return usage;
            }
            Msg::CancelLogin(id) => {
                if self
                    .signing_in
                    .get(&id)
                    .is_some_and(|login| login.stage == LoginStage::Browser)
                {
                    if let Some(login) = self.signing_in.remove(&id) {
                        login.handle.abort();
                        self.notice = None;
                    }
                }
            }
            Msg::LoginDone(id, result) => {
                if self.signing_in.remove(&id).is_none() {
                    return Task::none();
                }
                let usage = if result.is_ok() {
                    let diagnostics = if self.tab == Tab::Settings {
                        self.settings_diagnostics()
                    } else {
                        Task::none()
                    };
                    Task::batch([self.refresh_limits(Some(id)), diagnostics])
                } else {
                    Task::none()
                };
                return Task::batch([self.update(Msg::Done(result, false, Arc::default())), usage]);
            }
            Msg::Done(result, dialog, composers) => {
                for id in composers.iter() {
                    self.busy_composers.remove(id);
                }
                if dialog {
                    self.saving = false;
                    if result.is_ok() {
                        self.form = None;
                    }
                }
                match result {
                    Err(e) => self.notice = Some((e, true)),
                    Ok(Effect::Select(s)) if dialog && self.tab == Tab::Settings => {
                        self.selection = s;
                    }
                    Ok(Effect::Select(s)) => return self.select(s),
                    Ok(Effect::HealthChecked(id, status)) => {
                        self.settings.health.insert(id, status);
                        self.notice = Some((
                            format!(
                                "{} · {}",
                                self.feed.data.name(self.language(), id),
                                self.language().tr(status)
                            ),
                            false,
                        ));
                    }
                    Ok(Effect::Notice(n)) => self.notice = Some((n, false)),
                    Ok(Effect::ApiDeleted(id)) => self.api.deleted(id),
                    Ok(Effect::DraftsDiscarded) => {
                        for &id in composers.iter() {
                            self.clear_draft(id, None);
                        }
                    }
                    Ok(Effect::Sent(id, old, target)) => {
                        self.clear_draft(id, Some(&old));
                        if let Some(chat) = target {
                            if self.tab == Tab::Chats
                                && self.selection.chat == Some(id)
                                && self.selection.split.is_none()
                            {
                                self.selection.split = Some(chat);
                            }
                        }
                    }
                    Ok(Effect::EdgeSaved) => self.graph.reset_editor(),
                    Ok(Effect::Split(id)) => self.selection.split = Some(id),
                    Ok(Effect::Reload) => {}
                }
                return self.reload();
            }
            Msg::Run(a) => return self.run(a, false),
            Msg::CloseNotice => self.notice = None,
            Msg::Tab(tab) => {
                self.tab = tab;
                self.plugins.secrets.clear();
                if tab == Tab::Knowledge {
                    self.notice = None;
                    return self.kb_update(kb::Input::Load);
                }
                if tab == Tab::Plugins {
                    return self.plugin_update(plugins::Input::Load);
                }
                self.notice = None;
                if tab == Tab::Settings {
                    if self.settings.section == settings::Section::Api {
                        return self.api_update(api::Input::Load);
                    }
                    return self.settings_diagnostics();
                }
                if tab == Tab::Logs {
                    return self.logs();
                }
            }
            Msg::Select(s) => return self.select(s),
            Msg::ChooseAgent(id) => {
                if let Some(a) = self.feed.data.agent(id) {
                    self.nav.search = None;
                    return self.select(Selection {
                        project: Some(a.workspace_id),
                        agent: Some(id),
                        chat: self.nav.remembered.get(&id).copied(),
                        split: None,
                    });
                }
            }
            Msg::ChooseChat(id) => {
                if let Some(s) = self.feed.data.selection_for(id) {
                    self.nav.search = None;
                    return self.select(s);
                }
            }
            Msg::Palette(input) => return self.palette_input(input),
            Msg::Command(command) => return self.execute_command(command),
            Msg::Filter(filter) => self.mission.filter = filter,
            Msg::GraphPanel(panel) => self.mission.panel = panel,
            Msg::FindChats => {
                self.tab = Tab::Chats;
                if self.selection.split.is_some() {
                    self.inspector = None;
                }
                self.nav.search.get_or_insert_with(String::new);
                return iced::widget::operation::focus(iced::widget::Id::new(composer::SEARCH));
            }
            Msg::SearchChats(None)
                if self.nav.search.is_none() && self.nav.filter == ChatFilter::Drafts =>
            {
                return self.dispatch(Msg::ChatFilter(ChatFilter::All));
            }
            Msg::SearchChats(q) => self.nav.search = q,
            Msg::CheckDraft(id, checked) => {
                if checked
                    && self.nav.filter == ChatFilter::Drafts
                    && self.draft_preview(id).is_some()
                {
                    self.nav.checked_drafts.insert(id);
                } else {
                    self.nav.checked_drafts.remove(&id);
                }
            }
            Msg::ReviewDrafts(scope) => {
                if self.nav.filter == ChatFilter::Drafts {
                    if let Some(dialog) = self.review_drafts(scope) {
                        return self.dispatch(Msg::Open(dialog));
                    }
                }
            }
            Msg::ChatFilter(filter) => {
                if filter == ChatFilter::All {
                    self.nav.checked_drafts.clear();
                }
                self.nav.filter = filter;
                return view::drag::scroll_to_top();
            }
            Msg::AgentOptions(id, anchor) => {
                return view::visible_bounds(anchor)
                    .map(move |b| b.map_or(Msg::Close, |bounds| Msg::ShowAgent(id, bounds)));
            }
            Msg::ShowAgent(id, bounds) => self.agent_menu = Some((id, bounds)),
            Msg::ToggleSteps(id) => {
                if let Some(done) = self.feed.completed.get_mut(&id) {
                    done.expanded = !done.expanded;
                }
            }
            Msg::CopyCode(code) => {
                if let Some(p) = &mut self.artifact {
                    p.status = Some(("Copied".into(), false));
                }
                return iced::clipboard::write(code.to_string());
            }
            Msg::Options(id, anchor) => {
                return view::visible_bounds(anchor).map(move |bounds| {
                    bounds.map_or(Msg::Close, |b| Msg::Open(Dialog::Organize(id, b)))
                });
            }
            Msg::ScrollChats(delta) => return view::drag::scroll(delta),
            Msg::GroupOptions(key, anchor) => {
                return view::visible_bounds(anchor).map(move |b| {
                    b.map_or(Msg::Close, |bounds| {
                        Msg::Open(Dialog::GroupOptions(key.clone(), bounds))
                    })
                });
            }
            Msg::MoveGroup(key, to) => {
                self.form = None;
                if let Some(order) = self.feed.data.project_order(key, to) {
                    return self.run(Action::ProjectOrder(order), false);
                }
            }
            Msg::DropChat(id, change) => {
                if let ChatChange::Group(group) = &change {
                    let key = match group {
                        ChatGroup::Folder(name) => ChatGroup::Folder(name.to_lowercase()),
                        key => key.clone(),
                    };
                    if self.feed.data.groups.iter().any(|g| {
                        g.key == key && g.rows.iter().any(|&i| self.feed.data.chats[i].id == id)
                    }) {
                        return Task::none();
                    }
                    self.nav.expanded.insert(key, true);
                }
                return self.run(Action::Change(id, change), false);
            }
            Msg::Expand(key, opened) => {
                self.nav.expanded.insert(key, opened);
            }
            Msg::Settings(input) => return self.settings_update(input),
            Msg::Remote(input) => return self.remote_update(input),
            Msg::ChooseGroup(group) => {
                if let Some(form) = self.form.as_mut() {
                    let new_folder = matches!(&group,ChatGroup::Folder(name) if name.is_empty());
                    form.group = group;
                    if !new_folder {
                        return self.update(Msg::Save);
                    }
                }
            }
            Msg::Pin(id, pin) => {
                self.form = None;
                return self.run(Action::Change(id, ChatChange::Pin(pin)), false);
            }
            Msg::SetModel(id, model) => {
                if let Some(e) = self.engine.clone() {
                    if !self.feed.data.active(id) && self.nav.saving_models.insert(id) {
                        return Task::perform(
                            async move {
                                e.change_chat(id, ChatChange::Model(model))
                                    .await
                                    .map_err(error)
                            },
                            move |r| Msg::ModelSaved(id, r),
                        );
                    }
                }
            }
            Msg::ModelSaved(id, result) => {
                self.nav.saving_models.remove(&id);
                if let Err(e) = result {
                    self.notice = Some((e, true));
                }
                return self.reload();
            }
            Msg::Node(id) => {
                if let Some(a) = self.feed.data.agent(id) {
                    return self.select(Selection {
                        project: Some(a.workspace_id),
                        agent: Some(id),
                        ..Selection::default()
                    });
                }
            }
            Msg::Split(id) => {
                self.selection.split = id;
                return self.reload();
            }
            Msg::Earlier(id) => {
                *self.history_pages.entry(id).or_insert(1) += 1;
            }
            Msg::Edit(id, action) => {
                if let Some(editor) = self.feed.editors.get_mut(&id) {
                    if matches!(action, iced::widget::text_editor::Action::Edit(_)) {
                        self.autosave.text(id);
                    }
                    editor.perform(action);
                }
            }
            Msg::ReadPaste(id) => {
                return iced::clipboard::read().map(move |s| Msg::Paste(id, s.unwrap_or_default()))
            }
            Msg::Paste(id, s) => {
                if s.is_empty() {
                    return self.attach(attachments::Input::Begin(
                        Some(id),
                        attachments::Source::Clipboard,
                    ));
                }
                use iced::widget::text_editor::{Action, Edit};
                return self.update(Msg::Edit(id, Action::Edit(Edit::Paste(Arc::new(s)))));
            }
            Msg::Limits(input) => return self.limits_update(input),
            Msg::Artifact(input) => return self.artifact_update(input),
            Msg::Viewer(input) => return self.viewer_update(input),
            Msg::Attach(input) => return self.attach(input),
            Msg::ToggleInspector(id) => {
                self.inspector = match self.inspector {
                    Some((current, _)) if current == id => None,
                    Some((_, tab)) => Some((id, tab)),
                    None => Some((id, view::InspectorTab::Lineage)),
                }
            }
            Msg::Inspect(id, tab) => self.inspector = Some((id, tab)),
            Msg::Mention(id, name) => {
                if let Some(editor) = self.feed.editors.get_mut(&id) {
                    use iced::widget::text_editor::{Action, Edit};
                    self.autosave.text(id);
                    editor.perform(Action::SelectAll);
                    editor.perform(Action::Edit(Edit::Paste(Arc::new(format!("@{name} ")))));
                    use iced::advanced::widget::{operate, operation};
                    return operate(operation::scope(
                        composer::editor_id(id),
                        operation::focusable::focus_next(),
                    ));
                }
            }
            Msg::Send(id) | Msg::ConfirmHandoff(id, ..) => {
                let prompt = self
                    .feed
                    .editors
                    .get(&id)
                    .map(composer::prompt)
                    .unwrap_or_default();
                let draft = self.attachments.drafts.get(&id);
                let files = draft.map_or(&[][..], |d| d.files.as_slice());
                if (!prompt.trim().is_empty() || !files.is_empty())
                    && !self.autosave.conflicts.contains_key(&id)
                    && !draft.is_some_and(|d| d.loading > 0)
                    && !self.nav.saving_models.contains(&id)
                    && !self.feed.data.active(id)
                    && self.busy_composers.insert(id)
                {
                    let action = match composer::destination(&self.feed.data, id, &prompt) {
                        Ok(Some(mut transfer)) => {
                            if let Msg::ConfirmHandoff(_, source, edge) = msg {
                                transfer.approval = Some((source, edge));
                            }
                            Action::Handoff(id, prompt, files.to_vec(), transfer)
                        }
                        Ok(None) => Action::Send(id, prompt, files.to_vec()),
                        Err(e) => {
                            self.busy_composers.remove(&id);
                            self.notice = Some((error(e), true));
                            return Task::none();
                        }
                    };
                    return self.run(action, false);
                }
            }
            Msg::Copy(m) => return iced::clipboard::write(m.content.to_owned()),
            Msg::Open(d) => {
                self.form = Some(Form::new(d, &self.feed.data));
                self.notice = None;
            }
            Msg::Close if self.artifact.is_some() => self.artifact = None,
            Msg::Close if self.picker.is_some() => return self.import_update(import::Input::Close),
            Msg::Close => {
                if !self.saving {
                    self.form = None;
                    self.notice = None;
                }
            }
            Msg::Save => {
                if let Some(form) = &self.form {
                    if !self.saving {
                        match form.submit(&self.feed.data) {
                            Ok(action) => return self.run(action, true),
                            Err(e) => self.notice = Some((error(e), true)),
                        }
                    }
                }
            }
            Msg::Scope(scope) => self.graph.switch(scope),
            Msg::Camera(cam) => self.graph.camera = cam,
            Msg::Move(id, p) => {
                if let Some(n) = self
                    .feed
                    .data
                    .graph
                    .nodes
                    .iter_mut()
                    .find(|n| n.agent.id == id)
                {
                    n.agent.canvas_x = p.x;
                    n.agent.canvas_y = p.y;
                    return self.run(Action::Position(id, p), false);
                }
            }
            Msg::EditEdge(id) => {
                self.mission.panel = mission::Panel::Connections;
                self.graph.edit(&self.feed.data, id);
            }
            Msg::Source(a) => self.graph.editor.source = Some(a),
            Msg::Target(a) => self.graph.editor.target = Some(a),
            Msg::Memory(input) => return self.memory_update(input),
            Msg::Format(format) => self.graph.editor.format = format,
            Msg::Mode(mode) => self.graph.editor.mode = mode,
            Msg::Hops(n) => self.graph.editor.hops = n,
            Msg::Template(t) => self.graph.editor.template = t,
            Msg::SaveEdge => match self.graph.editor.action() {
                Ok(a) => return self.run(a, false),
                Err(e) => self.notice = Some((error(e), true)),
            },
            Msg::Logs(file, limit) => {
                self.file = file;
                self.limit = limit;
                return self.logs();
            }
            Msg::LogResult(rev, r) => {
                if rev == self.log_revision {
                    match r {
                        Ok(d) => self.log_lines = d,
                        Err(e) => self.notice = Some((e, true)),
                    }
                }
            }
            field => {
                if let Some(f) = &mut self.form {
                    match field {
                        Msg::Name(s) => f.name = s,
                        Msg::Provider(p) => {
                            f.api_service = None;
                            f.api_model = None;
                            f.provider = p;
                            f.channel = match p {
                                ProviderKind::Antigravity => AuthChannel::LocalDesktop,
                                ProviderKind::ChatGpt => AuthChannel::OAuth,
                                ProviderKind::Gemini | ProviderKind::ClaudeDesktop => {
                                    AuthChannel::Subscription
                                }
                            };
                        }
                        Msg::Endpoint(s) => f.endpoint = s,
                        Msg::Gate(input) => f.gate.update(input),
                        Msg::Policy(policy) => f.policy = policy,
                        Msg::System(a) => f.system.perform(a),
                        _ => {}
                    }
                }
            }
        }
        Task::none()
    }
}

// Keep one broadcast receiver alive across redraws. Creating a receiver
// inside stream() also avoids subscribing for discarded recipes.
struct MeshEvents(MeshOrchestrator);

impl iced::advanced::subscription::Recipe for MeshEvents {
    type Output = Msg;
    fn hash(&self, state: &mut iced::advanced::subscription::Hasher) {
        std::hash::Hash::hash(&std::any::TypeId::of::<Self>(), state);
    }

    fn stream(
        self: Box<Self>,
        _: iced::advanced::subscription::EventStream,
    ) -> iced::futures::stream::BoxStream<'static, Msg> {
        Box::pin(iced::futures::stream::unfold(
            self.0.subscribe(),
            |mut rx| async move {
                let event = match rx.recv().await {
                    Ok(event) => Some(event),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => return None,
                };
                Some((Msg::Event(event), rx))
            },
        ))
    }
}
