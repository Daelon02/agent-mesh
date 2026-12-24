use super::*;
use std::collections::BTreeSet;
use storage::history::{Archive, ImportResult, Source};

pub const PAGE: usize = 30;
#[derive(Clone)]
pub enum Input {
    Open(AgentId),
    Files,
    Local,
    Close,
    Loaded(uuid::Uuid, Result<Option<Arc<Archive>>, String>),
    Search(String),
    Page(usize),
    Preview(usize),
    Toggle(usize),
    Save,
    Imported(Arc<Archive>, Result<Arc<ImportResult>, String>),
}

pub enum Phase {
    Start,
    Reading,
    Choose(Arc<Archive>),
    Saving,
}

pub struct Picker {
    pub(super) key: uuid::Uuid,
    pub agent: AgentId,
    pub source: Source,
    pub phase: Phase,
    pub filter: String,
    pub matches: Vec<usize>,
    pub page: usize,
    pub selected: BTreeSet<usize>,
    pub preview: Option<usize>,
    pub error: Option<String>,
}

impl Picker {
    fn new(agent: AgentId, source: Source) -> Self {
        Self {
            key: uuid::Uuid::now_v7(),
            agent,
            source,
            phase: Phase::Start,
            filter: String::new(),
            matches: vec![],
            page: 0,
            selected: BTreeSet::new(),
            preview: None,
            error: None,
        }
    }
    fn search(&mut self, filter: String) {
        let Phase::Choose(list) = &self.phase else {
            return;
        };
        let q = filter.trim().to_lowercase();
        self.matches = list
            .chats
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (q.is_empty() || c.title.to_lowercase().contains(&q)).then_some(i))
            .collect();
        self.filter = filter;
        self.page = 0;
        self.preview = self.matches.first().copied();
    }
}

async fn load(lang: UiLanguage, source: Source, local: bool) -> AppResult<Option<Arc<Archive>>> {
    if local {
        return Archive::local_antigravity().await.map(Arc::new).map(Some);
    }
    let extensions: &[&str] = if source == Source::Antigravity {
        &["db"]
    } else {
        &["zip", "json"]
    };
    let Some(files) = rfd::AsyncFileDialog::new()
        .set_title(lang.tr("Choose conversation history"))
        .add_filter(source.label(), extensions)
        .pick_files()
        .await
    else {
        return Ok(None);
    };
    let paths = files
        .into_iter()
        .map(|file| file.path().to_owned())
        .collect();
    Archive::from_files(source, paths)
        .await
        .map(Arc::new)
        .map(Some)
}

impl App {
    pub fn import_update(&mut self, input: Input) -> Task<Msg> {
        let lang = self.language();
        use Input::*;
        if let Open(id) = input {
            if let Some(a) = self.feed.data.agent(id) {
                self.notice = None;
                self.picker = Some(Picker::new(id, Source::for_agent(a.provider_kind)));
            }
            return Task::none();
        }
        let Some(p) = self.picker.as_mut() else {
            return Task::none();
        };
        match input {
            Close if !matches!(p.phase, Phase::Saving) => self.picker = None,
            Files | Local if matches!(p.phase, Phase::Start) => {
                let key = p.key;
                let source = p.source;
                let local = matches!(input, Local);
                p.phase = Phase::Reading;
                p.error = None;
                return Task::perform(
                    async move { load(lang, source, local).await.map_err(error) },
                    move |r| Msg::Import(Loaded(key, r)),
                );
            }
            Loaded(key, result) if key == p.key => {
                p.phase = Phase::Start;
                match result {
                    Ok(Some(list)) => {
                        p.phase = Phase::Choose(list);
                        p.search(String::new());
                    }
                    Err(e) => p.error = Some(e),
                    Ok(None) => {}
                }
            }
            Search(q) => p.search(q),
            Page(n) if n < p.matches.len().div_ceil(PAGE) => {
                p.page = n;
                p.preview = p.matches.get(n * PAGE).copied();
            }
            Preview(i) => p.preview = Some(i),
            Toggle(i) => {
                if !p.selected.remove(&i) {
                    p.selected.insert(i);
                }
                p.preview = Some(i);
            }
            Save if !p.selected.is_empty() => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                let Phase::Choose(list) = &p.phase else {
                    return Task::none();
                };
                let items = Arc::clone(list);
                let id = p.agent;
                let selected: Vec<_> = p.selected.iter().copied().collect();
                p.phase = Phase::Saving;
                p.error = None;
                return Task::perform(
                    async move {
                        let result = engine
                            .import_chats(id, &items, &selected)
                            .await
                            .map(Arc::new)
                            .map_err(error);
                        (items, result)
                    },
                    |(items, result)| Msg::Import(Imported(items, result)),
                );
            }
            Imported(items, Err(e)) => {
                p.error = Some(e);
                p.phase = Phase::Choose(items);
            }
            Imported(_, Ok(result)) => {
                let agent = p.agent;
                self.picker = None;
                self.notice = Some((
                    localized!(
                        lang,
                        "Imported {} · Already in this agent {} · Original conversations unchanged",
                        "Імпортовано {} · Уже в агента {} · Оригінали розмов без змін",
                        result.created.len(),
                        result.existing
                    ),
                    false,
                ));
                return self.select(Selection {
                    project: self.feed.data.agent(agent).map(|a| a.workspace_id),
                    agent: Some(agent),
                    chat: Some(result.opened),
                    split: None,
                });
            }
            _ => {}
        }
        Task::none()
    }
}
