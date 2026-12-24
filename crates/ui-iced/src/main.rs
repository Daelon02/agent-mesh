#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod actions;
mod attachments;
mod composer;
mod data;
mod graph;
mod import;
mod limits;
mod mission;
mod palette;
#[cfg(test)]
mod tests;
mod view;
mod viewer;

use actions::{Action, Dialog, Effect, Form};
use core_domain::*;
use data::{Data, Diagnostics, Feed, Placement, Selection};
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
    iced::application("Agent Mesh", App::update, App::view)
        .theme(|_| view::theme())
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: Size::new(1320., 840.),
            min_size: Some(Size::new(1060., 690.)),
            position: iced::window::Position::Centered,
            ..Default::default()
        })
        .antialiasing(true)
        .run_with(move || App::boot(dir))?;
    Ok(())
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Chats,
    Inbox,
    Graph,
    Logs,
}
#[derive(Clone)]
enum Msg {
    Ready(Result<MeshOrchestrator, String>),
    Retry,
    Loaded(Result<Arc<Data>, String>),
    Event(Option<Event>),
    Tick,
    Import(import::Input),
    Done(Result<Effect, String>, bool, Option<ChatId>),
    LoginDone(AgentId, Result<Effect, String>),
    CancelLogin(AgentId),
    Run(Action),
    Tab(Tab),
    CloseNotice,
    Select(Selection),
    ChooseAgent(AgentId),
    ChooseChat(ChatId),
    Options(ChatId, iced::widget::container::Id),
    GroupOptions(ChatGroup, iced::widget::container::Id),
    MoveGroup(ChatGroup, Placement),
    DropChat(ChatId, ChatChange),
    ScrollChats(f32),
    SearchChats(Option<String>),
    Expand(ChatGroup, bool),
    Manage,
    ChooseGroup(ChatGroup),
    Pin(ChatId, bool),
    SetModel(ChatId, Option<ModelId>),
    ModelSaved(ChatId, Result<(), String>),
    Split(Option<ChatId>),
    Edit(ChatId, iced::widget::text_editor::Action),
    ReadPaste(ChatId),
    Paste(ChatId, String),
    AgentOptions(AgentId, iced::widget::container::Id),
    ShowAgent(AgentId, iced::Rectangle),
    ToggleSteps(MessageId),
    CopyCode(Arc<str>),
    FindChats,
    Palette(palette::Input),
    Command(palette::Command),
    Filter(mission::Filter),
    GraphPanel(mission::Panel),
    Attach(attachments::Input),
    Viewer(viewer::Input),
    Limits(limits::Input),
    Earlier(ChatId),
    Send(ChatId),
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
    Hops(String),
    Template(String),
    SaveEdge,
    Logs(&'static str, usize),
    LogResult(u64, Result<Arc<Diagnostics>, String>),
}
impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Agent Mesh event")
    }
}

#[derive(Default)]
struct Navigation {
    search: Option<String>,
    expanded: HashMap<ChatGroup, bool>,
    remembered: HashMap<AgentId, ChatId>,
    manage: bool,
    saving_models: HashSet<ChatId>,
}
struct LoginAttempt {
    stage: LoginStage,
    handle: iced::task::Handle,
}
struct App {
    nav: Navigation,
    mission: mission::Mission,
    palette: Option<palette::Palette>,
    path: PathBuf,
    engine: Option<MeshOrchestrator>,
    tab: Tab,
    feed: Feed,
    selection: Selection,
    loading: bool,
    dirty: bool,
    agent_menu: Option<(AgentId, iced::Rectangle)>,
    attachments: attachments::Attachments,
    viewer: Option<viewer::Viewer>,
    limits: limits::Limits,
    history_pages: HashMap<ChatId, usize>,
    sending: HashSet<ChatId>,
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
    fn boot(path: PathBuf) -> (Self, Task<Msg>) {
        let app = Self {
            nav: Navigation::default(),
            mission: Default::default(),
            palette: None,
            path,
            engine: None,
            tab: Tab::Chats,
            feed: Feed::default(),
            selection: Selection::default(),
            loading: false,
            dirty: false,
            agent_menu: None,
            attachments: Default::default(),
            viewer: None,
            limits: Default::default(),
            history_pages: HashMap::new(),
            sending: HashSet::new(),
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
        };
        let task = app.init();
        (app, task)
    }
    fn init(&self) -> Task<Msg> {
        let dir = self.path.clone();
        Task::perform(
            async move { data::connect(&dir).await.map_err(error) },
            Msg::Ready,
        )
    }
    fn subscription(&self) -> Subscription<Msg> {
        let Some(engine) = &self.engine else {
            return Subscription::none();
        };
        let events = Subscription::run_with_id(
            "mesh-events",
            iced::futures::stream::unfold(engine.subscribe(), |mut rx| async move {
                let event = match rx.recv().await {
                    Ok(event) => Some(event),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => return None,
                };
                Some((Msg::Event(event), rx))
            }),
        );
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
        Task::perform(
            async move { Data::load(&e, s).await.map(Arc::new).map_err(error) },
            Msg::Loaded,
        )
    }
    fn run(&mut self, action: Action, dialog: bool) -> Task<Msg> {
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        let path = self.path.clone();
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
                async move { action.run(e, path).await.map_err(error) },
                move |r| Msg::LoginDone(id, r),
            )
            .abortable();
            self.signing_in.insert(id, LoginAttempt { stage, handle });
            return task;
        }
        let chat = if let Action::Send(id, ..) = &action {
            Some(*id)
        } else {
            None
        };
        self.notice = None;
        if dialog {
            self.saving = true;
        }
        Task::perform(
            async move { action.run(e, path).await.map_err(error) },
            move |r| Msg::Done(r, dialog, chat),
        )
    }
    fn logs(&mut self) -> Task<Msg> {
        self.log_revision += 1;
        let rev = self.log_revision;
        Task::perform(
            data::diagnostics(self.path.clone(), self.file, self.limit),
            move |r| Msg::LogResult(rev, r.map(Arc::new).map_err(error)),
        )
    }
    fn select(&mut self, s: Selection) -> Task<Msg> {
        if self.selection.project != s.project {
            self.graph = graph::Graph::default();
        }
        self.selection = s;
        self.tab = Tab::Chats;
        self.reload()
    }
    fn update(&mut self, msg: Msg) -> Task<Msg> {
        let task = self.dispatch(msg);
        self.mission.mark_visible(self.tab, self.selection);
        task
    }

    fn dispatch(&mut self, msg: Msg) -> Task<Msg> {
        if matches!(
            msg,
            Msg::Run(_) | Msg::Open(_) | Msg::Close | Msg::Tab(_) | Msg::CancelLogin(_)
        ) {
            self.agent_menu = None;
        }
        match msg {
            Msg::Ready(Ok(e)) => {
                self.engine = Some(e);
                return self.reload();
            }
            Msg::Retry => {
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
                            menu.refresh(&data);
                        }
                        self.selection = data.selection;
                        self.graph.sync(&data);
                        self.feed.replace(Arc::unwrap_or_clone(data));
                        return limits;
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
                // Completed follows the assistant commit and identifies the
                // responding agent even for a newly routed, off-screen chat.
                let usage = match &event {
                    Some(Event::RunStateChanged {
                        agent_id,
                        state: RunState::Completed,
                        ..
                    }) => self.refresh_limits(Some(*agent_id)),
                    None => self.refresh_limits(None),
                    _ => Task::none(),
                };
                match &event {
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
                    self.refresh_limits(Some(id))
                } else {
                    Task::none()
                };
                return Task::batch([self.update(Msg::Done(result, false, None)), usage]);
            }
            Msg::Done(result, dialog, chat) => {
                if let Some(id) = chat {
                    self.sending.remove(&id);
                }
                if dialog {
                    self.saving = false;
                    if result.is_ok() {
                        self.form = None;
                    }
                }
                match result {
                    Err(e) => self.notice = Some((e, true)),
                    Ok(Effect::Select(s)) => return self.select(s),
                    Ok(Effect::Notice(n)) => self.notice = Some((n, false)),
                    Ok(Effect::Sent(id, old)) => {
                        self.attachments.drafts.remove(&id);
                        if let Some(editor) = self.feed.editors.get_mut(&id) {
                            if composer::prompt(editor) == old {
                                *editor = Default::default();
                            }
                        }
                    }
                    Ok(Effect::EdgeSaved) => self.graph.editor = graph::Editor::default(),
                    Ok(Effect::Split(id)) => self.selection.split = Some(id),
                    Ok(Effect::Reload) => {}
                }
                return self.reload();
            }
            Msg::Run(a) => return self.run(a, false),
            Msg::CloseNotice => self.notice = None,
            Msg::Tab(tab) => {
                self.tab = tab;
                self.notice = None;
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
                self.nav.search.get_or_insert_with(String::new);
                return iced::widget::text_input::focus(iced::widget::text_input::Id::new(
                    composer::SEARCH,
                ));
            }
            Msg::SearchChats(q) => self.nav.search = q,
            Msg::AgentOptions(id, anchor) => {
                return iced::widget::container::visible_bounds(anchor)
                    .map(move |b| b.map_or(Msg::Close, |bounds| Msg::ShowAgent(id, bounds)));
            }
            Msg::ShowAgent(id, bounds) => self.agent_menu = Some((id, bounds)),
            Msg::ToggleSteps(id) => {
                if let Some(done) = self.feed.completed.get_mut(&id) {
                    done.expanded = !done.expanded;
                }
            }
            Msg::CopyCode(code) => return iced::clipboard::write(code.to_string()),
            Msg::Options(id, anchor) => {
                return iced::widget::container::visible_bounds(anchor).map(move |bounds| {
                    bounds.map_or(Msg::Close, |b| Msg::Open(Dialog::Organize(id, b)))
                });
            }
            Msg::ScrollChats(delta) => return view::drag::scroll(delta),
            Msg::GroupOptions(key, anchor) => {
                return iced::widget::container::visible_bounds(anchor).map(move |b| {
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
            Msg::Manage => {
                self.nav.manage = self.tab != Tab::Chats || !self.nav.manage;
                self.tab = Tab::Chats;
            }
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
            Msg::Viewer(input) => return self.viewer_update(input),
            Msg::Attach(input) => return self.attach(input),
            Msg::Send(id) => {
                let prompt = self
                    .feed
                    .editors
                    .get(&id)
                    .map(composer::prompt)
                    .unwrap_or_default();
                let draft = self.attachments.drafts.get(&id);
                let files = draft.map_or(&[][..], |d| d.files.as_slice());
                if (!prompt.trim().is_empty() || !files.is_empty())
                    && !draft.is_some_and(|d| d.loading > 0)
                    && !self.nav.saving_models.contains(&id)
                    && !self.feed.data.active(id)
                    && self.sending.insert(id)
                {
                    return self.run(Action::Send(id, prompt, files.to_vec()), false);
                }
            }
            Msg::Copy(m) => return iced::clipboard::write(m.content.to_owned()),
            Msg::Open(d) => {
                self.form = Some(Form::new(d, &self.feed.data));
                self.notice = None;
            }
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
                        Ok(d) => self.diagnostics = d,
                        Err(e) => self.notice = Some((e, true)),
                    }
                }
            }
            field => {
                if let Some(f) = &mut self.form {
                    match field {
                        Msg::Name(s) => f.name = s,
                        Msg::Provider(p) => {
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
                        Msg::System(a) => f.system.perform(a),
                        _ => {}
                    }
                }
            }
        }
        Task::none()
    }
}
