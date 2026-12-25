use super::*;
use iced::widget::text_input;

pub const FIELD: &str = "command-search";
pub const WINDOW: usize = 10;

#[derive(Clone)]
pub enum Input {
    Toggle,
    Close,
    Search(String),
    Up,
    Down,
    Enter,
    Pick(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewChat,
    NewProject,
    NewAgent,
    Open(Tab),
    Split,
    Refresh,
    Chat(ChatId),
    Agent(AgentId),
    Project(WorkspaceId),
}

const ACTIONS: &[(Command, &str, &str)] = &[
    (Command::NewChat, "New Chat", "Ctrl+N"),
    (Command::NewProject, "New Project", ""),
    (Command::NewAgent, "New Agent", ""),
    (Command::Open(Tab::Chats), "Open Chats", "Ctrl+1"),
    (Command::Open(Tab::Inbox), "Open Inbox", "Ctrl+2"),
    (Command::Open(Tab::Graph), "Open Graph", "Ctrl+3"),
    (Command::Open(Tab::Logs), "Open Logs", "Ctrl+4"),
    (Command::Open(Tab::Plugins), "Open Plugins & MCP", "Ctrl+5"),
    (Command::Open(Tab::Knowledge), "Open Knowledge", "Ctrl+6"),
    (Command::Open(Tab::Settings), "Open Settings", "Ctrl+,"),
    (Command::Split, "Toggle Split View", "Ctrl+\\"),
    (Command::Refresh, "Refresh Models", ""),
];

pub struct Item {
    pub command: Command,
    pub title: String,
    pub detail: String,
}

impl Item {
    pub fn category(&self) -> &'static str {
        match self.command {
            Command::Chat(_) => "Chats",
            Command::Agent(_) | Command::Project(_) => "Agents & Projects",
            _ => "Actions",
        }
    }
}

#[derive(Default)]
pub struct Palette {
    pub query: String,
    pub items: Vec<Item>,
    pub selected: usize,
}

impl Palette {
    // Rebuild only on input or directory changes, never for token deltas.
    pub fn refresh(&mut self, d: &Data, lang: UiLanguage) {
        let current = self.items.get(self.selected).map(|i| i.command);
        self.items.clear();
        let query = self.query.to_lowercase();
        let mut add = |command, title: &str, detail: &str| {
            if !query.trim().is_empty() {
                let key = format!("{title} {detail}").to_lowercase();
                if !query.split_whitespace().all(|term| key.contains(term)) {
                    return;
                }
            }
            self.items.push(Item {
                command,
                title: title.into(),
                detail: detail.into(),
            });
        };
        for &(cmd, title, hint) in ACTIONS {
            add(cmd, lang.tr(title), hint);
        }
        for chat in &d.chats {
            if let Some(agent) = d.agent(chat.agent_id) {
                let model = d
                    .model(chat.id)
                    .or(agent.selected_model.as_ref())
                    .map_or(lang.tr("Default"), |m| m.0.as_str());
                let detail = format!(
                    "{} · {} · {}",
                    agent.name,
                    view::provider(agent.provider_kind),
                    model
                );
                add(Command::Chat(chat.id), &chat.title, &detail);
            }
        }
        for node in &d.graph.nodes {
            let agent = &node.agent;
            add(
                Command::Agent(agent.id),
                &agent.name,
                view::provider(agent.provider_kind),
            );
        }
        for project in &d.graph.workspaces {
            add(
                Command::Project(project.id),
                &project.name,
                lang.tr("Project"),
            );
        }
        self.selected = current
            .and_then(|cmd| self.items.iter().position(|i| i.command == cmd))
            .unwrap_or_default();
    }

    pub fn start(&self) -> usize {
        self.selected
            .saturating_sub(WINDOW / 2)
            .min(self.items.len().saturating_sub(WINDOW))
    }
}

impl App {
    pub fn palette_input(&mut self, input: Input) -> Task<Msg> {
        if matches!(input, Input::Toggle) && self.palette.is_none() {
            let mut menu = Palette::default();
            menu.refresh(&self.feed.data, self.settings.values.ui_language);
            self.palette = Some(menu);
            return text_input::focus(text_input::Id::new(FIELD));
        }
        let Some(menu) = &mut self.palette else {
            return Task::none();
        };
        let len = menu.items.len();
        match input {
            Input::Toggle | Input::Close => self.palette = None,
            Input::Search(q) => {
                menu.query = q;
                menu.refresh(&self.feed.data, self.settings.values.ui_language);
                menu.selected = 0;
            }
            Input::Up => {
                menu.selected = menu
                    .selected
                    .checked_sub(1)
                    .unwrap_or(len.saturating_sub(1))
            }
            Input::Down => {
                menu.selected = if menu.selected + 1 < len {
                    menu.selected + 1
                } else {
                    0
                }
            }
            Input::Enter | Input::Pick(_) => {
                let index = if let Input::Pick(index) = input {
                    index
                } else {
                    menu.selected
                };
                if let Some(item) = menu.items.get(index) {
                    let command = item.command;
                    self.palette = None;
                    return self.execute_command(command);
                }
            }
        }
        Task::none()
    }

    pub fn execute_command(&mut self, command: Command) -> Task<Msg> {
        use Command::*;
        let d = &self.feed.data;
        let s = d.selection;
        let msg = match command {
            Open(tab) => Msg::Tab(tab),
            NewProject => Msg::Open(Dialog::Project),
            NewChat | NewAgent if s.project.is_none() => Msg::Open(Dialog::Project),
            NewAgent => Msg::Open(Dialog::Agent(None)),
            NewChat if s.agent.is_none() => Msg::Open(Dialog::Agent(None)),
            NewChat => Msg::Open(Dialog::Chat(None)),
            Agent(id) => Msg::ChooseAgent(id),
            Project(id) => {
                self.nav.search = None;
                Msg::Select(Selection {
                    project: Some(id),
                    ..Selection::default()
                })
            }
            Chat(id) => Msg::ChooseChat(id),
            Refresh => match s.agent {
                Some(id) => Msg::Run(Action::Models(id)),
                None => {
                    self.notice = Some(("Select an agent to refresh models.".into(), false));
                    return Task::none();
                }
            },
            Split => {
                self.tab = Tab::Chats;
                if s.split.is_some() {
                    Msg::Split(None)
                } else if let Some(agent) = s.agent {
                    let neighbors = d.neighbors(agent);
                    if let Some(peer) = d.latest_neighbor(&neighbors) {
                        Msg::Split(Some(peer))
                    } else if let Some(node) = d
                        .graph
                        .nodes
                        .iter()
                        .find(|n| neighbors.contains(&n.agent.id))
                    {
                        Msg::Run(Action::NewSplit(node.agent.id))
                    } else {
                        Msg::Tab(Tab::Graph)
                    }
                } else {
                    Msg::Tab(Tab::Graph)
                }
            }
        };
        self.update(msg)
    }
}
