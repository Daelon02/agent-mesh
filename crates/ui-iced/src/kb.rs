use super::*;
use providers::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
pub enum Input {
    Load,
    Select(Option<KnowledgeBaseId>),
    Graph(KnowledgeBaseId),
    Move(KnowledgeBaseId, Point),
    FromChat(MessageId),
    SaveMessage,
    Dismiss,
    Name(String),
    Description(String),
    Workspace(Option<WorkspaceId>),
    Service(Option<ApiServiceId>),
    Model(String),
    Save,
    Delete,
    Confirm,
    Cancel,
    File,
    Remove(KnowledgeDocumentId),
    Reindex,
    Agent(AgentId),
    K(u8),
    Link(KnowledgeAgentLink),
    Unlink(KnowledgeBaseId, AgentId),
    Loaded(
        Uuid,
        Result<(Vec<ApiServiceConfig>, Vec<KnowledgeDocument>), String>,
    ),
    Done(Result<Outcome, String>),
    Query(String),
    Hits(Uuid, Result<Vec<KnowledgeHit>, String>),
}
#[derive(Clone)]
pub enum Outcome {
    Saved(KnowledgeCollection),
    Deleted,
    Indexed(bool, KnowledgeSource),
    Changed,
    Skipped,
}
#[derive(Default)]
pub struct State {
    pub editing: Option<KnowledgeBaseId>,
    pub name: String,
    pub description: String,
    pub workspace: Option<WorkspaceId>,
    pub service: Option<ApiServiceId>,
    pub model: String,
    pub docs: Vec<KnowledgeDocument>,
    pub profiles: Vec<ApiServiceConfig>,
    pub message: Option<MessageId>,
    pub confirm: bool,
    pub graph: Option<KnowledgeBaseId>,
    pub agent: Option<AgentId>,
    pub k: Option<u8>,
    pub query: String,
    pub hits: Vec<KnowledgeHit>,
    pub searching: Option<Uuid>,
    pub busy: bool,
    revision: Uuid,
    cancel: CancellationToken,
}
impl State {
    fn clear_results(&mut self) {
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.hits.clear();
        self.searching = None;
    }
    fn select(&mut self, c: Option<&KnowledgeCollection>, project: Option<WorkspaceId>) {
        self.editing = c.map(|c| c.id);
        self.workspace = c.map_or(project, |c| c.workspace_id);
        self.name = c.map(|c| c.name.clone()).unwrap_or_default();
        self.description = c.map(|c| c.description.clone()).unwrap_or_default();
        (self.service, self.model) = match c.map(|c| &c.embedding) {
            Some(EmbeddingBackend::ApiService { service_id, model }) => {
                (Some(*service_id), model.0.clone())
            }
            _ => (None, String::new()),
        };
        self.docs.clear();
        self.query.clear();
        self.confirm = false;
        self.clear_results();
    }
    fn backend(&self) -> EmbeddingBackend {
        self.service
            .map_or(EmbeddingBackend::LocalOffline, |service_id| {
                EmbeddingBackend::ApiService {
                    service_id,
                    model: ModelId(self.model.trim().into()),
                }
            })
    }
    fn config(&self, data: &Data) -> AppResult<KnowledgeCollection> {
        let bases = &data.graph.knowledge_bases;
        let old = bases.iter().find(|c| Some(c.id) == self.editing);
        let global = self.workspace.is_none();
        let y = bases
            .iter()
            .filter(|c| c.workspace_id == self.workspace)
            .map(|c| c.canvas_y + 154.)
            .fold(if global { -178. } else { 0. }, f32::max);
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| AppError::Validation("Invalid system clock".into()))?
            .as_millis() as i64;
        let c = KnowledgeCollection {
            id: self
                .editing
                .unwrap_or_else(|| KnowledgeBaseId(Uuid::now_v7())),
            name: self.name.trim().into(),
            description: self.description.trim().into(),
            workspace_id: self.workspace,
            embedding: self.backend(),
            canvas_x: old.map_or(if global { -648. } else { -324. }, |c| c.canvas_x),
            canvas_y: old.map_or(y, |c| c.canvas_y),
            created_at: old.map_or(created, |c| c.created_at),
        };
        c.validate()?;
        Ok(c)
    }
}
impl App {
    fn kb_load(&mut self, e: MeshOrchestrator) -> Task<Msg> {
        let id = self.kb.editing;
        let rev = Uuid::now_v7();
        self.kb.revision = rev;
        Task::perform(
            async move {
                let profiles = e.embedding_profiles().await.map_err(error)?;
                let docs = match id {
                    Some(id) => e.knowledge_documents(id).await.map_err(error)?,
                    None => vec![],
                };
                Ok((profiles, docs))
            },
            move |r| Msg::Kb(Input::Loaded(rev, r)),
        )
    }
    pub fn kb_update(&mut self, input: Input) -> Task<Msg> {
        use Input::*;
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        let data = &self.feed.data;
        let s = &mut self.kb;
        if s.busy && !matches!(input, Done(_) | Loaded(..) | Hits(..) | Graph(_)) {
            return Task::none();
        }
        if matches!(input, File | SaveMessage | Reindex | Query(_))
            && data
                .graph
                .knowledge_bases
                .iter()
                .any(|c| Some(c.id) == s.editing && s.backend() != c.embedding)
        {
            self.notice = Some((
                "Save the embedding changes before indexing or searching".into(),
                true,
            ));
            return Task::none();
        }
        match input {
            Graph(id) => {
                self.mission.panel = mission::Panel::Knowledge;
                s.graph = Some(id);
            }
            FromChat(id) => {
                s.message = Some(id);
                return self.dispatch(Msg::Tab(Tab::Knowledge));
            }
            Dismiss => s.message = None,
            Select(id) => {
                s.select(
                    data.graph.knowledge_bases.iter().find(|c| Some(c.id) == id),
                    self.selection.project,
                );
                if self.tab != Tab::Knowledge {
                    self.tab = Tab::Knowledge;
                    self.plugins.secrets.clear();
                }
                return self.kb_load(e);
            }
            Load => {
                let bases = &data.graph.knowledge_bases;
                let base = bases
                    .iter()
                    .find(|c| Some(c.id) == s.editing)
                    .or_else(|| bases.first());
                s.select(base, self.selection.project);
                return self.kb_load(e);
            }
            Loaded(rev, r) if rev == s.revision => match r {
                Ok((profiles, docs)) => {
                    s.profiles = profiles;
                    s.docs = docs;
                }
                Err(err) => self.notice = Some((err, true)),
            },
            Loaded(..) => {}
            Name(v) => s.name = v,
            Description(v) => s.description = v,
            Workspace(w) => s.workspace = w,
            Service(id) => {
                s.clear_results();
                s.query.clear();
                s.service = id;
                s.model.clear();
            }
            Model(m) => {
                s.clear_results();
                s.query.clear();
                s.model = m;
            }
            Agent(id) => s.agent = Some(id),
            K(k) => s.k = Some(k),
            Delete => s.confirm = true,
            Cancel => s.confirm = false,
            Query(v) => {
                s.clear_results();
                s.query = v;
                let Some(id) = s.editing.filter(|_| !s.query.trim().is_empty()) else {
                    return Task::none();
                };
                let rev = Uuid::now_v7();
                s.searching = Some(rev);
                let token = s.cancel.clone();
                let q = s.query.clone();
                return Task::perform(
                    async move {
                        tokio::select! {
                            _=token.cancelled()=>return Ok(vec![]),
                            _=tokio::time::sleep(std::time::Duration::from_millis(420))=>{}
                        }
                        e.search_knowledge(id, &q, 5, token).await.map_err(error)
                    },
                    move |r| Msg::Kb(Hits(rev, r)),
                );
            }
            Hits(rev, r) if s.searching == Some(rev) => {
                s.searching = None;
                match r {
                    Ok(h) => s.hits = h,
                    Err(err) => self.notice = Some((err, true)),
                }
            }
            Hits(..) => {}
            Done(r) => {
                s.busy = false;
                s.confirm = false;
                let out = match r {
                    Ok(o) => o,
                    Err(err) => {
                        self.notice = Some((err, true));
                        return Task::none();
                    }
                };
                match out {
                    Outcome::Saved(c) => s.select(Some(&c), self.selection.project),
                    Outcome::Deleted => s.select(None, self.selection.project),
                    Outcome::Indexed(added, source) => {
                        if source == KnowledgeSource::Chat {
                            s.message = None;
                        }
                        self.notice = Some((
                            if added {
                                "Document indexed"
                            } else {
                                "Already indexed"
                            }
                            .into(),
                            false,
                        ));
                    }
                    Outcome::Skipped => return Task::none(),
                    Outcome::Changed => {}
                }
                s.clear_results();
                let query = s.query.clone();
                let search = if !query.is_empty() && self.tab == Tab::Knowledge {
                    self.kb_update(Query(query))
                } else {
                    Task::none()
                };
                return Task::batch([self.reload(), self.kb_load(e), search]);
            }
            op => {
                let id = s.editing;
                let message = s.message;
                let config = matches!(op, Save).then(|| s.config(data));
                s.busy = true;
                self.notice = None;
                return Task::perform(
                    async move {
                        let current = || {
                            id.ok_or_else(|| AppError::Validation("Select a knowledge base".into()))
                        };
                        let token = CancellationToken::new();
                        if let Some(config) = config {
                            let c = config?;
                            e.save_knowledge_base(&c).await?;
                            return Ok(Outcome::Saved(c));
                        }
                        match op {
                            Confirm => {
                                e.delete_knowledge_base(current()?).await?;
                                return Ok(Outcome::Deleted);
                            }
                            Move(id, p) => e.update_kb_position(id, p.x, p.y).await?,
                            Link(link) => e.link_knowledge_agent(link).await?,
                            Unlink(id, a) => e.unlink_knowledge_agent(id, a).await?,
                            File => {
                                let Some(f) = rfd::AsyncFileDialog::new().pick_file().await else {
                                    return Ok(Outcome::Skipped);
                                };
                                return Ok(Outcome::Indexed(
                                    e.ingest_knowledge_file(current()?, f.path(), token).await?,
                                    KnowledgeSource::File,
                                ));
                            }
                            SaveMessage => {
                                if let Some(m) = message {
                                    return Ok(Outcome::Indexed(
                                        e.ingest_chat_message(current()?, m, token).await?,
                                        KnowledgeSource::Chat,
                                    ));
                                }
                            }
                            Remove(doc) => e.delete_knowledge_document(doc).await?,
                            Reindex => e.reindex_knowledge_base(current()?, token).await?,
                            _ => return Ok(Outcome::Skipped),
                        }
                        Ok::<_, AppError>(Outcome::Changed)
                    },
                    |r| Msg::Kb(Done(r.map_err(error))),
                );
            }
        }
        Task::none()
    }
}
