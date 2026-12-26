use crate::i18n::Translate;
use crate::view::markdown::{LiveMessage, ParsedMessage};
use core_domain::*;
use orchestrator::{
    Entity, GraphScope, GraphSnapshot, MeshOrchestrator, OrchestratorEvent as Event,
    ProviderRegistry,
};
use providers::chrome_cdp::ChromeDiscovery;
use providers::ReplyStage;
use std::cell::RefCell;
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use storage::{MessageLink, SqliteRepository};

pub fn data_dir() -> AppResult<PathBuf> {
    let dir = |key| {
        env::var_os(key)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = dir("AGENT_MESH_DATA_DIR") {
        return Ok(path);
    }
    let home = dir("HOME");
    let base = match env::consts::OS {
        "windows" => dir("LOCALAPPDATA"),
        "macos" => home.map(|p| p.join("Library/Application Support")),
        _ => dir("XDG_DATA_HOME")
            .filter(|p| p.is_absolute())
            .or_else(|| home.map(|p| p.join(".local/share"))),
    };
    base.map(|p| p.join("agent-mesh"))
        .ok_or_else(|| AppError::NotFound("Set AGENT_MESH_DATA_DIR to a writable directory".into()))
}

pub async fn connect(path: &Path) -> AppResult<MeshOrchestrator> {
    providers::oauth::ensure_config(path).await?;
    let file = path.join("agent_mesh.db");
    let db = file
        .to_str()
        .ok_or_else(|| AppError::Validation("Unsupported data directory".into()))?
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    let repo = SqliteRepository::connect_and_migrate(&format!("sqlite://{db}")).await?;
    Ok(MeshOrchestrator::new(
        Arc::new(repo),
        Arc::new(ProviderRegistry::new(path)),
    ))
}

#[derive(Clone, Default)]
pub struct Diagnostics {
    pub oauth_path: PathBuf,
    pub connections: Vec<(ProviderKind, bool)>,
    pub chrome: Option<PathBuf>,
}

pub async fn log_tail(path: PathBuf, file: &'static str, limit: usize) -> AppResult<String> {
    tokio::task::spawn_blocking(move || {
        Ok(telemetry::read_log_tail(&path.join("logs"), file, limit)?.join("\n"))
    })
    .await
    .map_err(|_| AppError::Telemetry("Cannot read logs".into()))?
}

pub async fn diagnostics(path: PathBuf) -> AppResult<Diagnostics> {
    let oauth_path = providers::oauth::config_path(&path);
    let mut connections = providers::oauth::configured(&path).await;
    for kind in [ProviderKind::Gemini, ProviderKind::ClaudeDesktop] {
        connections.push((kind, providers::subscription::installed(&path, kind).await));
    }
    tokio::task::spawn_blocking(move || {
        Ok(Diagnostics {
            oauth_path,
            connections,
            chrome: ChromeDiscovery::find().ok(),
        })
    })
    .await
    .map_err(|_| AppError::Telemetry("Cannot read diagnostics".into()))?
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub project: Option<WorkspaceId>,
    pub agent: Option<AgentId>,
    pub chat: Option<ChatId>,
    pub split: Option<ChatId>,
}

#[derive(Default, Clone)]
pub struct Data {
    pub graph: GraphSnapshot,
    agent_index: HashMap<AgentId, usize>,
    pub selection: Selection,
    pub chats: Vec<ChatThread>,
    pub prefs: HashMap<ChatId, ChatPreferences>,
    pub groups: Vec<ChatList>,
    pub pinned: Vec<usize>,
    chat_index: HashMap<ChatId, usize>,
    pub models: HashMap<AgentId, Vec<ModelDescriptor>>,
    pub draft_previews: HashMap<ChatId, String>,
    pub restored: HashMap<ChatId, ChatDraft>,
    pub versions: HashMap<ChatId, orchestrator::DraftVersion>,
    pub api_usage: HashMap<MessageId, ApiUsage>,
    pub memory: HashMap<WorkspaceId, Vec<ProjectMemoryEntry>>,
    pub budgets: HashMap<ChatId, ContextBreakdown>,
    pub summaries: HashMap<ChatId, ChatSummary>,
    pub outputs: HashMap<ChatId, Vec<ToolArtifact>>,
    pub history: HashMap<ChatId, Vec<Arc<ChatMessage>>>,
    pub attachments: HashMap<MessageId, Vec<crate::attachments::Card>>,
    pub code: HashMap<MessageId, Vec<(String, Arc<str>)>>,
    pub links: HashMap<MessageId, Vec<MessageLink>>,
}

#[derive(Clone)]
pub struct ChatList {
    pub key: ChatGroup,
    pub name: String,
    pub pinned: bool,
    pub rows: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    Pinned,
    Projects,
    Before(ChatGroup),
    After(ChatGroup),
}

impl Data {
    pub fn selection_for(&self, id: ChatId) -> Option<Selection> {
        let chat = self.chat(id)?;
        let agent = self.agent(chat.agent_id)?;
        Some(Selection {
            agent: Some(agent.id),
            project: Some(agent.workspace_id),
            chat: Some(id),
            split: None,
        })
    }
    pub fn model(&self, id: ChatId) -> Option<&ModelId> {
        self.prefs.get(&id)?.model.as_ref()
    }
    // Directory rows arrive sorted by last activity. Group once per snapshot, not per animation frame.
    fn index_directory(
        &mut self,
        items: Vec<(ChatThread, ChatPreferences)>,
        layout: Vec<SidebarProject>,
    ) {
        let projects: HashMap<_, _> = self
            .graph
            .workspaces
            .iter()
            .map(|w| (w.id, w.name.clone()))
            .collect();
        let by_name: HashMap<_, _> = self
            .graph
            .workspaces
            .iter()
            .map(|w| (w.name.to_lowercase(), w.id))
            .collect();
        let mut groups = HashMap::<ChatGroup, usize>::new();
        for (chat, prefs) in items {
            let Some(agent) = self.agent(chat.agent_id) else {
                continue;
            };
            let (key, name) = match &prefs.group {
                ChatGroup::Automatic if prefs.folder_hint.is_none() => (
                    ChatGroup::Project(agent.workspace_id),
                    projects
                        .get(&agent.workspace_id)
                        .cloned()
                        .unwrap_or_else(|| agent.name.clone()),
                ),
                ChatGroup::Project(ws) => (
                    ChatGroup::Project(*ws),
                    projects
                        .get(ws)
                        .cloned()
                        .unwrap_or_else(|| agent.name.clone()),
                ),
                ChatGroup::Ungrouped => (ChatGroup::Ungrouped, "Other chats".to_owned()),
                group => {
                    let name = if let ChatGroup::Folder(name) = group {
                        name
                    } else {
                        prefs.folder_hint.as_ref().unwrap_or(&agent.name)
                    };
                    let normalized = name.to_lowercase();
                    if let Some(ws) = by_name.get(&normalized) {
                        (
                            ChatGroup::Project(*ws),
                            projects.get(ws).cloned().unwrap_or_else(|| name.clone()),
                        )
                    } else {
                        (ChatGroup::Folder(normalized), name.clone())
                    }
                }
            };
            let index = *groups.entry(key.clone()).or_insert_with(|| {
                self.groups.push(ChatList {
                    key,
                    name,
                    pinned: false,
                    rows: Vec::new(),
                });
                self.groups.len() - 1
            });
            let i = self.chats.len();
            if prefs.pinned {
                self.pinned.push(i);
            }
            self.groups[index].rows.push(i);
            self.chat_index.insert(chat.id, i);
            self.prefs.insert(chat.id, prefs);
            self.chats.push(chat);
        }
        self.pinned
            .sort_by_key(|&i| self.prefs[&self.chats[i].id].pin_order);
        // Empty projects are valid drop targets too.
        for workspace in &self.graph.workspaces {
            let key = ChatGroup::Project(workspace.id);
            if !groups.contains_key(&key) {
                self.groups.push(ChatList {
                    key,
                    name: workspace.name.clone(),
                    pinned: false,
                    rows: Vec::new(),
                });
            }
        }
        let prefs: HashMap<_, _> = layout.iter().map(|entry| (&entry.key, entry)).collect();
        for group in &mut self.groups {
            if let Some(entry) = prefs.get(&group.key) {
                group.pinned = entry.pinned;
                if let Some(label) = &entry.folder_label {
                    group.name.clone_from(label);
                }
            }
        }
        self.groups.sort_by_key(|g| {
            (
                !g.pinned,
                g.key == ChatGroup::Ungrouped,
                prefs
                    .get(&g.key)
                    .and_then(|p| p.position)
                    .unwrap_or(i64::MAX),
            )
        });
    }

    pub fn project_order(&self, key: ChatGroup, to: Placement) -> Option<Vec<(ChatGroup, bool)>> {
        let mut order: Vec<_> = self
            .groups
            .iter()
            .filter(|g| g.key != ChatGroup::Ungrouped)
            .map(|g| (g.key.clone(), g.pinned))
            .collect();
        let from = order.iter().position(|(k, _)| *k == key)?;
        let (_, was_pinned) = order.remove(from);
        let (index, pinned) = match &to {
            Placement::Pinned => (order.partition_point(|(_, pin)| *pin), true),
            Placement::Projects => (order.partition_point(|(_, pin)| *pin), false),
            Placement::Before(anchor) | Placement::After(anchor) => {
                let i = order.iter().position(|(k, _)| k == anchor)?;
                (
                    i + usize::from(matches!(to, Placement::After(_))),
                    order[i].1,
                )
            }
        };
        if from == index && pinned == was_pinned {
            return None;
        }
        order.insert(index, (key, pinned));
        Some(order)
    }

    pub fn agent(&self, id: AgentId) -> Option<&AgentConfig> {
        self.graph
            .nodes
            .get(*self.agent_index.get(&id)?)
            .map(|n| &n.agent)
    }
    pub fn name(&self, lang: UiLanguage, id: AgentId) -> &str {
        self.agent(id).map_or(lang.tr("Unknown"), |a| &a.name)
    }
    pub fn chat(&self, id: ChatId) -> Option<&ChatThread> {
        self.chats.get(*self.chat_index.get(&id)?)
    }
    pub fn deletion_warning(&self, lang: UiLanguage, entity: Entity) -> String {
        // Sidebar placement is independent of ownership. Count the same
        // records as the SQLite cascade, including chats shown elsewhere.
        match entity {
            Entity::Workspace(id) => {
                let name = self
                    .graph
                    .workspaces
                    .iter()
                    .find(|w| w.id == id)
                    .map_or(lang.tr("project"), |w| w.name.as_str());
                let agents = self
                    .graph
                    .nodes
                    .iter()
                    .filter(|n| n.agent.workspace_id == id)
                    .count();
                let chats = self
                    .chats
                    .iter()
                    .filter(|c| self.agent(c.agent_id).is_some_and(|a| a.workspace_id == id))
                    .count();
                let collections = self
                    .graph
                    .knowledge_bases
                    .iter()
                    .filter(|b| b.workspace_id == Some(id))
                    .count();
                localized!(lang,
                    "Permanently delete “{name}”?\nAgents: {agents} · Chats: {chats} · Collections: {collections}\nAll chats owned by these agents will be deleted, including drafts and attachments. Chats owned by other projects will stay.",
                    "Назавжди видалити «{name}»?\nАгентів: {agents} · Чатів: {chats} · Колекцій: {collections}\nУсі чати цих агентів буде видалено разом із чернетками й вкладеннями. Чати агентів інших проєктів збережуться.")
            }
            Entity::Agent(id) => {
                let name = self.name(lang, id);
                let chats = self.chats.iter().filter(|c| c.agent_id == id).count();
                localized!(lang,
                    "Permanently delete agent “{name}” and its connections? All its local chats ({chats}), drafts and attachments will be deleted. The provider account and API profile will stay.",
                    "Назавжди видалити агента «{name}» і його зв’язки? Усі його локальні чати ({chats}), чернетки й вкладення буде видалено. Обліковий запис провайдера та профіль API збережуться.")
            }
            Entity::Chat(id) => {
                let name = self.chat(id).map_or(lang.tr("chat"), |c| c.title.as_str());
                localized!(lang,
                    "Permanently delete “{name}” from Agent Mesh, including messages, drafts and attachments?",
                    "Назавжди видалити чат «{name}» з Agent Mesh разом із повідомленнями, чернетками й вкладеннями?")
            }
            Entity::Edge(_) => lang.tr("Delete connection?").to_owned(),
        }
    }
    pub fn visible_target(&self, agent: AgentId) -> Option<ChatId> {
        [self.selection.chat, self.selection.split]
            .into_iter()
            .flatten()
            .find(|id| self.chat(*id).is_some_and(|c| c.agent_id == agent))
    }
    pub fn active(&self, id: ChatId) -> bool {
        self.graph.runs.iter().any(|r| r.chat_id == id)
    }
    pub fn latest_neighbor(&self, neighbors: &HashSet<AgentId>) -> Option<ChatId> {
        self.chats
            .iter()
            .filter(|c| neighbors.contains(&c.agent_id))
            .max_by_key(|c| (c.created_at, c.id.0))
            .map(|c| c.id)
    }
    pub fn neighbors(&self, agent: AgentId) -> HashSet<AgentId> {
        self.graph
            .edges
            .iter()
            .filter_map(|e| {
                if e.source_agent_id == agent {
                    Some(e.target_agent_id)
                } else if e.target_agent_id == agent {
                    Some(e.source_agent_id)
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub async fn load(engine: &MeshOrchestrator, selected: Selection) -> AppResult<Self> {
        Self::load_except(engine, selected, &HashMap::new()).await
    }

    pub async fn load_except(
        engine: &MeshOrchestrator,
        mut selected: Selection,
        editors: &HashMap<ChatId, u64>,
    ) -> AppResult<Self> {
        let graph = engine.graph_snapshot(GraphScope::AllProjects).await?;
        selected.project = selected
            .project
            .filter(|id| graph.workspaces.iter().any(|w| w.id == *id))
            .or_else(|| graph.workspaces.first().map(|w| w.id));
        let mut agents = graph
            .nodes
            .iter()
            .filter(|n| Some(n.agent.workspace_id) == selected.project);
        selected.agent = selected
            .agent
            .filter(|id| agents.clone().any(|n| n.agent.id == *id))
            .or_else(|| agents.next().map(|n| n.agent.id));
        let (draft_previews, versions) = engine.draft_directory().await?;
        let mut data = Self {
            draft_previews,
            versions,
            agent_index: graph
                .nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (n.agent.id, i))
                .collect(),
            graph,
            ..Self::default()
        };
        data.index_directory(
            engine.chat_directory().await?,
            engine.sidebar_projects().await?,
        );
        // If the primary chat was deleted, keep the other pane in view.
        if selected.chat.is_some_and(|id| data.chat(id).is_none()) {
            if let Some(peer) = selected.split.and_then(|id| data.selection_for(id)) {
                selected = peer;
            }
        }
        if let Some(agent) = selected.agent {
            selected.chat = selected
                .chat
                .filter(|id| data.chat(*id).is_some_and(|c| c.agent_id == agent))
                .or_else(|| {
                    data.chats
                        .iter()
                        .find(|c| c.agent_id == agent)
                        .map(|c| c.id)
                });
            let neighbors = data.neighbors(agent);
            selected.split = selected.split.filter(|id| {
                Some(*id) != selected.chat
                    && data
                        .chat(*id)
                        .is_some_and(|c| c.agent_id == agent || neighbors.contains(&c.agent_id))
            });
            data.models
                .insert(agent, engine.load_cached_models(agent).await?);
            if let Some(peer) = selected
                .split
                .and_then(|id| data.chat(id))
                .map(|c| c.agent_id)
                .filter(|id| *id != agent)
            {
                data.models
                    .insert(peer, engine.load_cached_models(peer).await?);
            }
            for id in [selected.chat, selected.split].into_iter().flatten() {
                if editors.get(&id).is_none_or(|rev| {
                    *rev < data.versions.get(&id).copied().unwrap_or_default().revision
                }) {
                    let (version, draft) = engine.draft_snapshot(id).await?;
                    data.versions.insert(id, version);
                    data.restored.insert(id, draft);
                }
                if let Some(ws) = data
                    .chat(id)
                    .and_then(|c| data.agent(c.agent_id))
                    .map(|a| a.workspace_id)
                {
                    if let std::collections::hash_map::Entry::Vacant(slot) = data.memory.entry(ws) {
                        slot.insert(engine.list_project_memory(ws).await?);
                    }
                }
                data.budgets
                    .insert(id, engine.estimate_context(id, "").await?);
                if let Some(summary) = engine.chat_summary(id).await? {
                    data.summaries.insert(id, summary);
                }
                data.outputs.insert(id, engine.tool_artifacts(id).await?);
                data.history.insert(
                    id,
                    engine
                        .list_messages(id)
                        .await?
                        .into_iter()
                        .map(Arc::new)
                        .collect(),
                );
                data.api_usage.extend(engine.chat_usage(id).await?);
                // Index the loaded histories once per snapshot, outside the frame loop.
                for message in &data.history[&id] {
                    let blocks = crate::view::markdown::code_blocks(&message.content);
                    if !blocks.is_empty() {
                        data.code.insert(message.id, blocks);
                    }
                }
                let previews = engine.attachment_previews(id).await?;
                for (message, preview) in previews {
                    data.attachments
                        .entry(message)
                        .or_default()
                        .push((&preview).into());
                }
                for link in engine.message_links(id).await? {
                    let key = if link.source_chat == id {
                        link.source
                    } else {
                        link.target
                    };
                    data.links.entry(key).or_default().push(link);
                }
            }
        } else {
            selected.chat = None;
            selected.split = None;
        }
        data.selection = selected;
        Ok(data)
    }
}

// The database and routing always receive the full answer immediately.
// The UI advances a byte cursor at grapheme boundaries, including for final-only replies.
#[derive(Default)]
struct Reveal {
    pub(crate) rendered: LiveMessage,
    shown: usize,
    step: usize,
}
impl Reveal {
    fn advance(&mut self, text: &str) {
        use unicode_segmentation::UnicodeSegmentation;
        let rest = &text[self.shown..];
        if rest.is_empty() {
            self.step = 0;
            return;
        }
        // Keep large batches to roughly 1.6s without rescanning the growing prefix.
        self.step = self.step.max(rest.len().div_ceil(50)).max(3);
        let count = rest
            .grapheme_indices(true)
            .skip(1)
            .find(|(i, _)| *i >= self.step)
            .map_or(rest.len(), |(i, _)| i);
        self.shown += count;
        if self.shown == text.len() {
            self.step = 0;
        }
    }
}

pub struct Draft {
    pub chat: ChatId,
    pub stage: ReplyStage,
    pub started: Instant,
    pub received: String,
    cursor: Reveal,
    pub tools: Vec<(String, bool)>,
    stages: Vec<ReplyStage>,
}
impl Draft {
    pub fn body(&self, lang: UiLanguage) -> crate::view::Ui<'static> {
        self.cursor.rendered.view(lang, self.visible())
    }
    fn new(chat: ChatId) -> Self {
        Self {
            chat,
            stage: ReplyStage::Preparing,
            started: Instant::now(),
            received: String::new(),
            cursor: Reveal::default(),
            tools: vec![],
            stages: vec![ReplyStage::Preparing],
        }
    }
    fn progress(&mut self, stage: ReplyStage) {
        if self.stage != stage {
            self.stage = stage;
            self.stages.push(stage);
        }
    }
    pub fn visible(&self) -> &str {
        &self.received[..self.cursor.shown]
    }
}

pub struct Completion {
    pub tools: Vec<(String, bool)>,
    pub elapsed: Duration,
    pub stages: Vec<ReplyStage>,
    pub expanded: bool,
}

#[derive(Default)]
pub struct Feed {
    parsed: RefCell<HashMap<MessageId, ParsedMessage>>,
    pub editors: HashMap<ChatId, iced::widget::text_editor::Content>,
    pub completed: HashMap<MessageId, Completion>,
    pub data: Data,
    pub drafts: HashMap<RunId, Draft>,
    finishing: HashMap<MessageId, (Arc<ChatMessage>, Reveal)>,
}

impl Feed {
    pub fn body(&self, lang: UiLanguage, m: &ChatMessage) -> crate::view::Ui<'static> {
        if let Some((_, cursor)) = self.finishing.get(&m.id) {
            return cursor.rendered.view(lang, self.displayed(m));
        }
        self.parsed
            .borrow_mut()
            .entry(m.id)
            .or_insert_with(|| ParsedMessage::new(&m.content, m.role == MessageRole::User))
            .view(lang)
    }

    pub fn replace(&mut self, data: Data) {
        let visible: HashSet<_> = data.history.values().flatten().map(|m| m.id).collect();
        self.parsed.get_mut().retain(|id, _| visible.contains(id));
        self.editors.retain(|id, _| data.chat(*id).is_some());
        for id in [data.selection.chat, data.selection.split]
            .into_iter()
            .flatten()
        {
            self.editors.entry(id).or_default();
        }
        let active: HashSet<_> = data.graph.runs.iter().map(|r| r.run_id).collect();
        self.drafts.retain(|run, _| active.contains(run));
        for r in &data.graph.runs {
            self.drafts
                .entry(r.run_id)
                .or_insert_with(|| Draft::new(r.chat_id));
        }
        self.finishing
            .retain(|_, (m, _)| data.history.contains_key(&m.chat_id));
        self.data = data;
    }

    pub fn displayed<'a>(&self, m: &'a ChatMessage) -> &'a str {
        self.finishing
            .get(&m.id)
            .and_then(|(_, cursor)| m.content.get(..cursor.shown))
            .unwrap_or(&m.content)
    }

    pub fn interval(&self) -> Option<Duration> {
        if !self.finishing.is_empty()
            || self.drafts.values().any(|d| {
                self.data.history.contains_key(&d.chat) && d.cursor.shown < d.received.len()
            })
        {
            Some(Duration::from_millis(32))
        } else if self
            .drafts
            .values()
            .any(|d| self.data.history.contains_key(&d.chat))
        {
            Some(Duration::from_millis(250))
        } else {
            None
        }
    }
    pub fn tick(&mut self) {
        for d in self.drafts.values_mut() {
            if self.data.history.contains_key(&d.chat) {
                d.cursor.advance(&d.received);
            }
        }
        self.finishing.retain(|_, (msg, cursor)| {
            cursor.advance(&msg.content);
            cursor.shown < msg.content.len()
        });
    }

    /// A missing event denotes a broadcast gap. Drop partial text and resync both panes.
    pub fn apply(&mut self, event: Option<Event>) -> bool {
        let graph = &mut self.data.graph;
        match event {
            None => {
                self.drafts.clear();
                self.finishing.clear();
            }
            // Standalone compact operations have no assistant message to commit.
            Some(Event::RunProgress {
                run_id,
                stage: ReplyStage::Compacting,
                ..
            }) if !self.drafts.contains_key(&run_id) => return false,
            Some(Event::RunProgress {
                chat_id,
                run_id,
                stage,
            }) => {
                self.drafts
                    .entry(run_id)
                    .or_insert_with(|| Draft::new(chat_id))
                    .progress(stage);
                return false;
            }
            Some(Event::VerificationApprovalRequested { request }) => {
                if !graph
                    .verification_approvals
                    .iter()
                    .any(|v| v.id == request.id)
                {
                    graph.verification_approvals.push(request);
                }
            }
            Some(Event::VerificationApprovalClosed { id }) => {
                graph.verification_approvals.retain(|v| v.id != id)
            }
            Some(Event::VerificationFinished {
                run_id,
                passed: false,
                ..
            }) => {
                if let Some(draft) = self.drafts.get_mut(&run_id) {
                    draft.received.clear();
                    draft.cursor = Reveal::default();
                }
                return false;
            }
            Some(
                Event::VerificationFinished { .. }
                | Event::ApiSpendChanged
                | Event::ApiBudgetWarning { .. },
            ) => return false,
            Some(Event::ToolFinished { call, success }) => {
                self.drafts
                    .entry(call.run)
                    .or_insert_with(|| Draft::new(call.chat))
                    .tools
                    .push((call.label, success));
                return false;
            }
            Some(Event::ToolApprovalRequested { .. } | Event::LoginProgress { .. }) => {
                return false
            }
            Some(Event::MessageDelta {
                chat_id,
                run_id,
                text,
            }) => {
                let draft = self
                    .drafts
                    .entry(run_id)
                    .or_insert_with(|| Draft::new(chat_id));
                draft.progress(ReplyStage::Writing);
                draft.received.push_str(&text);
                return false;
            }
            Some(Event::MessageCommitted { run_id, message }) => {
                let assistant = message.role == MessageRole::Assistant;
                let draft = if assistant {
                    self.drafts.remove(&run_id)
                } else {
                    None
                };
                if let Some(draft) = &draft {
                    self.completed
                        .entry(message.id)
                        .or_insert_with(|| Completion {
                            elapsed: draft.started.elapsed(),
                            tools: draft.tools.clone(),
                            stages: draft.stages.clone(),
                            expanded: false,
                        });
                }
                if let Some(history) = self.data.history.get_mut(&message.chat_id) {
                    if history.iter().any(|m| m.id == message.id) {
                        return false;
                    }
                    if assistant {
                        let cursor = draft
                            .filter(|d| message.content.starts_with(d.visible()))
                            .map(|d| d.cursor)
                            .unwrap_or_default();
                        if cursor.shown < message.content.len() {
                            self.finishing
                                .insert(message.id, (Arc::clone(&message), cursor));
                        }
                    }
                    history.push(message);
                }
            }
            Some(Event::RunStateChanged {
                run_id,
                chat_id,
                state: RunState::Streaming,
                agent_id,
            }) => {
                if let Some(node) = self
                    .data
                    .agent_index
                    .get(&agent_id)
                    .and_then(|&i| graph.nodes.get_mut(i))
                {
                    node.state = RunState::Streaming;
                }
                self.drafts
                    .entry(run_id)
                    .or_insert_with(|| Draft::new(chat_id));
                if !graph.runs.iter().any(|r| r.run_id == run_id) {
                    graph.runs.push(orchestrator::LiveRun {
                        chat_id,
                        run_id,
                        incoming: None,
                        queued: Vec::new(),
                    });
                }
            }
            Some(Event::RunStateChanged { run_id, .. }) => {
                self.drafts.remove(&run_id);
                graph.runs.retain(|r| r.run_id != run_id);
            }
            Some(Event::PendingApprovalCreated { approval }) => {
                if !graph.pending_approvals.contains(&approval) {
                    graph.pending_approvals.push(approval);
                }
            }
            Some(Event::PendingApprovalResolved { approval, .. }) => {
                graph.pending_approvals.retain(|p| *p != approval)
            }
            _ => {}
        }
        true
    }
}
