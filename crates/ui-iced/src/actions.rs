use super::*;
use providers::ProviderHealth;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, PartialEq)]
pub enum Dialog {
    Project,
    Agent(Option<AgentId>),
    Chat(Option<ChatId>),
    Organize(ChatId, iced::Rectangle),
    GroupOptions(ChatGroup, iced::Rectangle),
    RenameGroup(ChatGroup),
    Remove(Entity),
    RemoveApi(ApiServiceId),
    DiscardDraft(ChatId),
    DiscardDrafts(drafts::Scope, Arc<[ChatId]>),
}

pub struct Form {
    pub gate: gates::Editor,
    pub policy: FanInPolicy,
    pub dialog: Dialog,
    pub name: String,
    pub project: Option<WorkspaceId>,
    pub group: ChatGroup,
    pub provider: ProviderKind,
    pub channel: AuthChannel,
    pub api_service: Option<ApiServiceId>,
    pub api_model: Option<ModelId>,
    pub endpoint: String,
    pub system: iced::widget::text_editor::Content,
}
impl Form {
    pub fn new(dialog: Dialog, data: &Data) -> Self {
        let mut form = Self {
            gate: Default::default(),
            policy: FanInPolicy::Immediate,
            dialog: dialog.clone(),
            name: String::new(),
            project: data.selection.project,
            group: ChatGroup::Automatic,
            provider: ProviderKind::Antigravity,
            channel: AuthChannel::LocalDesktop,
            api_service: None,
            api_model: None,
            endpoint: String::new(),
            system: iced::widget::text_editor::Content::new(),
        };
        match dialog {
            Dialog::RenameGroup(key) => {
                if let Some(group) = data.groups.iter().find(|g| g.key == key) {
                    form.name.clone_from(&group.name);
                }
            }
            Dialog::Agent(Some(id)) => {
                if let Some(a) = data.agent(id) {
                    form.name = a.name.to_owned();
                    form.gate = gates::Editor::from_config(a.verification_gate.as_ref());
                    form.policy = a.fan_in_policy;
                    form.project = Some(a.workspace_id);
                    form.provider = a.provider_kind;
                    form.system = iced::widget::text_editor::Content::with_text(&a.system_prompt);
                    form.channel = a.auth_mode.channel();
                    if let AuthMode::ApiKey { secret_key_name } = &a.auth_mode {
                        form.api_service = ApiServiceId::from_key(secret_key_name).ok();
                        form.api_model = a.selected_model.clone();
                    }
                    if let AuthMode::LocalDesktop { endpoint, .. } = &a.auth_mode {
                        form.endpoint = endpoint.clone().unwrap_or_default();
                    }
                }
            }
            Dialog::Organize(id, _) => {
                form.group = data
                    .prefs
                    .get(&id)
                    .map(|p| p.group.clone())
                    .unwrap_or_default();
            }
            Dialog::Chat(Some(id)) => {
                if let Some(c) = data.chat(id) {
                    form.name = c.title.to_owned();
                }
            }
            _ => {}
        }
        form
    }
    pub fn submit(&self, data: &Data) -> AppResult<Action> {
        let name = self.name.trim().to_owned();
        let s = data.selection;
        match self.dialog {
            Dialog::Project => Ok(Action::Project(name)),
            Dialog::RenameGroup(ref key) => {
                let folded = name.to_lowercase();
                if data.groups.iter().any(|g| {
                    &g.key != key
                        && (g.name.to_lowercase() == folded
                            || matches!(&g.key,ChatGroup::Folder(k) if *k==folded))
                }) {
                    return Err(AppError::Validation("This name is already in use".into()));
                }
                Ok(Action::RenameGroup(key.clone(), name))
            }
            Dialog::GroupOptions(..) => Err(AppError::Validation("Choose a project action".into())),
            Dialog::Organize(id, _) => {
                let group = match &self.group {
                    ChatGroup::Folder(n) if n.is_empty() => ChatGroup::Folder(name),
                    g => g.clone(),
                };
                Ok(Action::Change(id, ChatChange::Group(group)))
            }
            Dialog::Chat(Some(id)) => Ok(Action::Rename(id, name)),
            Dialog::Chat(None) => Ok(Action::Chat(
                s.agent.ok_or_else(|| AppError::NotFound("agent".into()))?,
                name,
            )),
            Dialog::DiscardDraft(id) => Ok(Action::DiscardDrafts(Arc::from([id]))),
            Dialog::DiscardDrafts(_, ref ids) => Ok(Action::DiscardDrafts(Arc::clone(ids))),
            Dialog::Remove(entity) => Ok(Action::Delete(entity)),
            Dialog::RemoveApi(id) => Ok(Action::DeleteApi(id)),
            Dialog::Agent(id) => {
                let workspace_id = self
                    .project
                    .ok_or_else(|| AppError::NotFound("project".into()))?;
                let session = SessionState::Disconnected;
                let agent_id = id.unwrap_or_else(|| AgentId(Uuid::now_v7()));
                let mode = match self.channel {
                    AuthChannel::ApiKey => AuthMode::ApiKey {
                        secret_key_name: self
                            .api_service
                            .ok_or_else(|| AppError::Validation("Select an API service".into()))?
                            .secret_key(),
                    },
                    AuthChannel::Subscription => AuthMode::Subscription { session },
                    AuthChannel::OAuth => {
                        let key = match id.and_then(|id| data.agent(id)) {
                            Some(AgentConfig {
                                provider_kind,
                                auth_mode: AuthMode::OAuth { account_key, .. },
                                ..
                            }) if *provider_kind == self.provider => account_key.clone(),
                            _ => agent_id.to_string(),
                        };
                        AuthMode::OAuth {
                            account_key: key,
                            session,
                        }
                    }
                    AuthChannel::LocalDesktop if self.provider == ProviderKind::Antigravity => {
                        let url = self.endpoint.trim();
                        AuthMode::LocalDesktop {
                            endpoint: (!url.is_empty()).then(|| url.into()),
                            session,
                        }
                    }
                    _ => data
                        .agent(agent_id)
                        .ok_or_else(|| AppError::Validation("Invalid sign-in channel".into()))?
                        .auth_mode
                        .clone(),
                };
                // Reuse holes after deletions instead of stacking a new node
                // on top of the last existing node.
                let occupied: HashSet<_> = data
                    .graph
                    .nodes
                    .iter()
                    .filter(|n| n.agent.workspace_id == workspace_id)
                    .map(|n| {
                        (
                            (n.agent.canvas_x / 320.).round() as i32,
                            (n.agent.canvas_y / 174.).round() as i32,
                        )
                    })
                    .collect();
                let slot = (0..=occupied.len())
                    .find(|i| !occupied.contains(&((i % 3) as i32, (i / 3) as i32)))
                    .ok_or_else(|| AppError::Graph("No free canvas position".into()))?;
                let mut agent = match id {
                    Some(id) => data
                        .agent(id)
                        .cloned()
                        .ok_or_else(|| AppError::NotFound("agent".into()))?,
                    None => AgentConfig {
                        verification_gate: None,
                        fan_in_policy: Default::default(),
                        id: agent_id,
                        workspace_id,
                        name: String::new(),
                        provider_kind: self.provider,
                        auth_mode: mode.clone(),
                        node_target: NodeTarget::Local,
                        selected_model: None,
                        system_prompt: String::new(),
                        canvas_x: (slot % 3) as f32 * 320.,
                        canvas_y: (slot / 3) as f32 * 174.,
                        created_at: SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map_err(|_| AppError::Validation("Invalid system clock".into()))?
                            .as_millis() as i64,
                    },
                };
                let same_transport = agent.provider_kind == self.provider
                    && match (&agent.auth_mode, &mode) {
                        (
                            AuthMode::OAuth { account_key: a, .. },
                            AuthMode::OAuth { account_key: b, .. },
                        ) => a == b,
                        (
                            AuthMode::LocalDesktop { endpoint: a, .. },
                            AuthMode::LocalDesktop { endpoint: b, .. },
                        ) => a == b,
                        (AuthMode::Subscription { .. }, AuthMode::Subscription { .. }) => true,
                        (a, b) => a == b,
                    };
                if !same_transport {
                    agent.auth_mode = mode;
                    agent.selected_model = None;
                }
                if self.channel == AuthChannel::ApiKey {
                    agent.selected_model = self.api_model.clone()
                }
                agent.verification_gate = self.gate.config()?;
                agent.fan_in_policy = self.policy;
                agent.name = name;
                agent.provider_kind = self.provider;
                agent.system_prompt = self.system.text().trim_end().to_owned();
                Ok(Action::Agent(Box::new(agent), id.is_none()))
            }
        }
    }
}

#[derive(Clone)]
pub enum Action {
    Project(String),
    RenameGroup(ChatGroup, String),
    ProjectOrder(Vec<(ChatGroup, bool)>),
    Agent(Box<AgentConfig>, bool),
    Chat(AgentId, String),
    Rename(ChatId, String),
    Delete(Entity),
    DeleteApi(ApiServiceId),
    DiscardDrafts(Arc<[ChatId]>),
    Models(AgentId),
    Change(ChatId, ChatChange),
    Login(AgentId),
    Logout(AgentId),
    Health(AgentId),
    Send(ChatId, String, Vec<Attachment>),
    Handoff(ChatId, String, Vec<Attachment>, composer::Transfer),
    Fork(ChatId, MessageId, ForkMode),
    Cancel(ChatId),
    NewSplit(AgentId),
    Forward(MessageId, EdgeId, Option<ChatId>),
    Approve(MessageId, EdgeId, Option<ChatId>),
    Reject(MessageId, EdgeId),
    Replay(AgentId),
    Check(VerificationId, bool),
    Flush(AgentId),
    Policy(AgentId, FanInPolicy),
    Edge(
        Option<EdgeId>,
        AgentId,
        AgentId,
        EdgeMode,
        HandoffFormat,
        Option<String>,
    ),
    Position(AgentId, iced::Point),
}
#[derive(Clone, Copy)]
pub enum ForkMode {
    Open,
    Split,
}

#[derive(Clone)]
pub enum Effect {
    Reload,
    Notice(String),
    HealthChecked(AgentId, &'static str),
    Select(Selection),
    Sent(ChatId, String, Option<ChatId>),
    DraftsDiscarded,
    ApiDeleted(ApiServiceId),
    Split(ChatId),
    EdgeSaved,
}

impl Action {
    pub async fn run(
        self,
        e: MeshOrchestrator,
        path: PathBuf,
        lang: UiLanguage,
    ) -> AppResult<Effect> {
        self.run_checked(e, path, lang, &HashMap::new()).await
    }

    pub async fn run_checked(
        self,
        e: MeshOrchestrator,
        path: PathBuf,
        lang: UiLanguage,
        versions: &HashMap<ChatId, u64>,
    ) -> AppResult<Effect> {
        let key = |id| {
            versions.get(&id).map_or_else(
                || orchestrator::DraftKey::from(id),
                |rev| orchestrator::DraftKey::at(id, *rev),
            )
        };
        use Action::*;
        match self {
            RenameGroup(key, name) => e.rename_group(&key, &name).await?,
            ProjectOrder(order) => e.save_project_order(&order).await?,
            Project(name) => {
                return Ok(Effect::Select(Selection {
                    project: Some(e.create_workspace(&name).await?.id),
                    ..Selection::default()
                }))
            }
            Agent(a, create) => {
                if matches!(
                    a.auth_mode,
                    AuthMode::LocalDesktop {
                        endpoint: Some(_),
                        ..
                    }
                ) {
                    use orchestrator::{ProviderFactory, ProviderRegistry};
                    ProviderRegistry::new(path).resolve(&a)?;
                }
                if create {
                    e.create_agent(&a).await?;
                    return Ok(Effect::Select(Selection {
                        project: Some(a.workspace_id),
                        agent: Some(a.id),
                        ..Selection::default()
                    }));
                }
                let old = e.get_agent(a.id).await?;
                let account_change = old.provider_kind != a.provider_kind
                    || old.auth_mode.channel() != a.auth_mode.channel()
                    || matches!((&old.auth_mode,&a.auth_mode),
                        (AuthMode::WebSubscription{profile_name:left,..},AuthMode::WebSubscription{profile_name:right,..}) if left!=right);
                if account_change
                    && e.list_chats(a.id)
                        .await?
                        .iter()
                        .any(|c| c.external_thread_id.is_some())
                {
                    return Err(AppError::Validation("This agent has bound conversations. Create another agent to switch accounts or transports.".into()));
                }
                e.update_agent(&a).await?;
            }
            Chat(agent, name) => {
                let a = e.get_agent(agent).await?;
                let c = e.create_chat(agent, &name).await?;
                return Ok(Effect::Select(Selection {
                    project: Some(a.workspace_id),
                    agent: Some(agent),
                    chat: Some(c.id),
                    split: None,
                }));
            }
            Rename(id, name) => e.rename_chat(id, &name).await?,
            DiscardDrafts(ids) => {
                e.discard_checked(&ids.iter().copied().map(key).collect::<Vec<_>>())
                    .await?;
                return Ok(Effect::DraftsDiscarded);
            }
            DeleteApi(id) => {
                e.delete_api_service(id).await?;
                return Ok(Effect::ApiDeleted(id));
            }
            Delete(entity) => match entity {
                Entity::Agent(id) => e.delete_agent(id).await?,
                Entity::Chat(id) => e.delete_chat(id).await?,
                Entity::Workspace(id) => e.delete_workspace(id).await?,
                Entity::Edge(id) => {
                    e.delete_edge(id).await?;
                    return Ok(Effect::EdgeSaved);
                }
            },
            Change(id, change) => e.change_chat(id, change).await?,
            Models(id) => {
                return Ok(Effect::Notice(localized!(
                    lang,
                    "{} models loaded",
                    "Завантажено моделей: {}",
                    e.refresh_models(id).await?.len()
                )))
            }
            Login(id) => {
                e.open_login_browser(id).await?;
                let agent = e.get_agent(id).await?;
                if matches!(
                    agent.auth_mode.channel(),
                    AuthChannel::OAuth | AuthChannel::Subscription
                ) {
                    let list = e.refresh_models(id).await.map_err(|err| {
                        AppError::Provider(localized!(lang, "Signed in, but loading models failed. Try Refresh Models. {}", "Вхід виконано, але моделі не завантажено. Натисніть «Оновити моделі». {}",
                            lang.notice(&error(err))
                        ))
                    })?;
                    if agent.provider_kind == ProviderKind::ClaudeDesktop {
                        return Ok(Effect::Notice(localized!(lang, "{} signed in · {} models · Turn off Usage credits in Claude to stop at your plan limit.", "{} · Вхід виконано · Моделей: {} · Вимкніть додаткові платні кредити в Claude, щоб не перевищувати ліміт плану.",agent.name,list.len())));
                    }
                    if list.is_empty() {
                        return Ok(Effect::Notice(
                            "Signed in · No models available for this account.".into(),
                        ));
                    }
                    return Ok(Effect::Notice(localized!(
                        lang,
                        "{} signed in · {} models available",
                        "{} · Вхід виконано · Доступно моделей: {}",
                        agent.name,
                        list.len()
                    )));
                }
                return Ok(Effect::Notice(
                    "Complete sign-in in Chrome, then refresh models.".into(),
                ));
            }
            Logout(id) => {
                e.logout_agent(id).await?;
                let notice =
                    if e.get_agent(id).await?.auth_mode.channel() == AuthChannel::Subscription {
                        "Agent disconnected. The official client stays signed in."
                    } else {
                        "Signed out on this device"
                    };
                return Ok(Effect::Notice(notice.into()));
            }
            Health(id) => {
                let health = match e.agent_health(id).await? {
                    ProviderHealth::Ready => "Ready",
                    ProviderHealth::AwaitingManualLogin => "Sign-in required",
                    ProviderHealth::Unavailable => "Unavailable",
                };
                return Ok(Effect::HealthChecked(id, health));
            }
            Send(id, prompt, files) => {
                e.send_with_attachments(key(id), &prompt, files).await?;
                return Ok(Effect::Sent(id, prompt, None));
            }
            Handoff(source, prompt, files, transfer) => {
                let id = e
                    .handoff(
                        key(source),
                        transfer.agent,
                        transfer.chat,
                        &transfer.instruction,
                        files,
                        transfer.approval,
                    )
                    .await?;
                return Ok(Effect::Sent(source, prompt, Some(id)));
            }
            Fork(source, through, mode) => {
                let branch = e.fork_chat(source, through).await?;
                let agent = e.get_agent(branch.agent_id).await?;
                let (chat, split) = match mode {
                    ForkMode::Open => (branch.id, None),
                    ForkMode::Split => (source, Some(branch.id)),
                };
                return Ok(Effect::Select(Selection {
                    project: Some(agent.workspace_id),
                    agent: Some(agent.id),
                    chat: Some(chat),
                    split,
                }));
            }
            Cancel(id) => e.cancel_run(id).await?,
            NewSplit(agent) => {
                let a = e.get_agent(agent).await?;
                return Ok(Effect::Split(e.create_chat(agent, &a.name).await?.id));
            }
            Forward(m, id, target) => {
                return Ok(Effect::Notice(
                    if e.forward_message(m, id, target).await?.is_some() {
                        "Forwarded"
                    } else {
                        "Already delivered"
                    }
                    .into(),
                ));
            }
            Approve(m, id, target) => {
                e.approve_forwarding(m, id, target).await?;
            }
            Reject(m, id) => e.reject_forwarding(m, id).await?,
            Replay(id) => {
                e.rerun_from_agent(id, None).await?;
            }
            Check(id, allow) => e.decide_verification(id, allow).await?,
            Flush(id) => {
                e.flush_fan_in_barrier(id).await?;
            }
            Policy(id, policy) => e.set_fan_in_policy(id, policy).await?,
            Edge(id, source, target, mode, format, template) => {
                if let Some(id) = id {
                    let mut edge = e.get_edge(id).await?;
                    edge.handoff_format = format;
                    edge.mode = mode;
                    edge.transform_template = template;
                    edge.source_agent_id = source;
                    edge.target_agent_id = target;
                    e.update_edge(edge).await?;
                } else {
                    e.create_edge_with_format(source, target, mode, template, format)
                        .await?;
                }
                return Ok(Effect::EdgeSaved);
            }
            Position(id, p) => e.update_agent_position(id, p.x, p.y).await?,
        }
        Ok(Effect::Reload)
    }
}
