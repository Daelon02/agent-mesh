use crate::{
    now_ms, validate_text, Entity, GraphNode, GraphScope, GraphSnapshot, MeshOrchestrator,
    OrchestratorEvent as Event, State,
};
use core_domain::{
    would_create_cycle, AgentConfig, AgentEdge, AgentId, AppError, AppResult, AuthChannel,
    AuthMode, ChatChange, ChatGroup, ChatId, ChatMessage, ChatPreferences, ChatThread, EdgeId,
    EdgeMode, MessageId, ModelDescriptor, ProviderKind, RunState, Workspace, WorkspaceId,
};
use providers::ProviderHealth;
use std::collections::HashSet;
use uuid::Uuid;

fn validate_position(x: f32, y: f32) -> AppResult<()> {
    if !x.is_finite() || !y.is_finite() {
        return Err(AppError::Validation("invalid canvas position".into()));
    }
    Ok(())
}

fn validate_agent(agent: &AgentConfig) -> AppResult<()> {
    if let Some(gate) = &agent.verification_gate {
        gate.validate()?;
    }
    validate_text(&agent.name)?;
    validate_position(agent.canvas_x, agent.canvas_y)?;
    if let Some(model) = &agent.selected_model {
        validate_text(&model.0)?;
    }
    if !matches!(
        (agent.provider_kind, agent.auth_mode.channel()),
        (
            ProviderKind::Antigravity | ProviderKind::ClaudeDesktop,
            AuthChannel::LocalDesktop
        ) | (
            ProviderKind::ChatGpt | ProviderKind::ClaudeDesktop,
            AuthChannel::WebSubscription
        ) | (
            ProviderKind::ChatGpt | ProviderKind::Gemini | ProviderKind::ClaudeDesktop,
            AuthChannel::OAuth | AuthChannel::ApiKey
        ) | (
            ProviderKind::Gemini | ProviderKind::ClaudeDesktop,
            AuthChannel::Subscription
        )
    ) {
        return Err(AppError::Validation(
            "unsupported provider or channel".into(),
        ));
    }
    match &agent.auth_mode {
        AuthMode::OAuth { account_key, .. } => providers::oauth::validate_account_key(account_key),
        AuthMode::WebSubscription { profile_name, .. } => validate_text(profile_name),
        AuthMode::LocalDesktop {
            endpoint: Some(url),
            ..
        } => validate_text(url),
        _ => Ok(()),
    }
}

impl State {
    fn ensure_idle(&self, chat: ChatId) -> AppResult<()> {
        if self.active.contains_key(&chat) {
            return Err(busy());
        }
        Ok(())
    }
}

pub(super) fn busy() -> AppError {
    AppError::Validation("chat has an active generation".into())
}

impl MeshOrchestrator {
    pub async fn create_workspace(&self, name: &str) -> AppResult<Workspace> {
        validate_text(name)?;
        let value = Workspace {
            id: WorkspaceId(Uuid::now_v7()),
            name: name.trim().into(),
            created_at: now_ms()?,
        };
        self.repo.create_workspace(&value).await?;
        self.emit(Event::Created(Entity::Workspace(value.id)));
        Ok(value)
    }

    pub async fn list_workspaces(&self) -> AppResult<Vec<Workspace>> {
        self.repo.list_workspaces().await
    }
    pub async fn get_workspace(&self, id: WorkspaceId) -> AppResult<Workspace> {
        self.repo.get_workspace(id).await
    }
    pub async fn update_workspace(&self, workspace: &Workspace) -> AppResult<()> {
        validate_text(&workspace.name)?;
        self.repo.update_workspace(workspace).await?;
        self.emit(Event::Updated(Entity::Workspace(workspace.id)));
        Ok(())
    }

    pub async fn sidebar_projects(&self) -> AppResult<Vec<core_domain::SidebarProject>> {
        self.repo.sidebar_projects().await
    }

    pub async fn save_project_order(&self, order: &[(ChatGroup, bool)]) -> AppResult<()> {
        let mut seen = HashSet::new();
        for (key, _) in order {
            match key {
                ChatGroup::Project(_) => {}
                ChatGroup::Folder(folder) => validate_text(folder)?,
                _ => return Err(AppError::Validation("Choose a project or folder".into())),
            }
            if !seen.insert(key) {
                return Err(AppError::Validation(
                    "Duplicate project in sidebar order".into(),
                ));
            }
        }
        self.repo.save_project_order(order).await?;
        self.emit(Event::SidebarProjectsUpdated);
        Ok(())
    }

    pub async fn rename_group(&self, key: &ChatGroup, name: &str) -> AppResult<()> {
        let name = name.trim();
        validate_text(name)?;
        if name.chars().count() > 100 || name.contains(char::is_control) {
            return Err(AppError::Validation(
                "Use a name of up to 100 characters".into(),
            ));
        }
        let folded = name.to_lowercase();
        if self
            .list_workspaces()
            .await?
            .iter()
            .any(|w| key != &ChatGroup::Project(w.id) && w.name.to_lowercase() == folded)
        {
            return Err(AppError::Validation(
                "This project name is already in use".into(),
            ));
        }
        match key {
            ChatGroup::Project(id) => {
                let mut ws = self.get_workspace(*id).await?;
                ws.name = name.to_owned();
                self.update_workspace(&ws).await
            }
            ChatGroup::Folder(folder) => {
                validate_text(folder)?;
                self.repo.rename_sidebar_folder(folder, name).await?;
                self.emit(Event::SidebarProjectsUpdated);
                Ok(())
            }
            _ => Err(AppError::Validation("Choose a project or folder".into())),
        }
    }

    pub async fn delete_workspace(&self, id: WorkspaceId) -> AppResult<()> {
        let mut state = self.state.lock().await;
        if state.active.values().any(|run| run.workspace == id) {
            return Err(busy());
        }
        let agents: HashSet<_> = self
            .repo
            .list_agents(id)
            .await?
            .into_iter()
            .map(|a| a.id)
            .collect();
        self.repo.delete_workspace(id).await?;
        self.prune_barriers(&mut state, |a, b, _| {
            agents.contains(&a) || agents.contains(&b)
        });
        state.last.retain(|agent, _| !agents.contains(agent));
        self.invalidate(&mut state, |p| {
            agents.contains(&p.source_agent_id) || agents.contains(&p.target_agent_id)
        });
        self.emit(Event::Deleted(Entity::Workspace(id)));
        Ok(())
    }

    pub async fn create_agent(&self, agent: &AgentConfig) -> AppResult<()> {
        validate_agent(agent)?;
        self.validate_api_agent(agent).await?;
        let _guard = self.state.lock().await;
        self.repo.get_workspace(agent.workspace_id).await?;
        self.repo.create_agent(agent).await?;
        self.emit(Event::Created(Entity::Agent(agent.id)));
        Ok(())
    }

    pub async fn get_agent(&self, id: AgentId) -> AppResult<AgentConfig> {
        self.repo.get_agent(id).await
    }
    pub async fn list_agents(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentConfig>> {
        self.repo.list_agents(workspace).await
    }
    pub async fn update_agent(&self, agent: &AgentConfig) -> AppResult<()> {
        validate_agent(agent)?;
        self.validate_api_agent(agent).await?;
        let mut state = self.state.lock().await;
        if state.active.values().any(|run| run.agent == agent.id) {
            return Err(busy());
        }
        let old = self.get_agent(agent.id).await?;
        if old.workspace_id != agent.workspace_id {
            return Err(AppError::Validation(
                "cannot move agent between projects".into(),
            ));
        }
        self.repo.update_agent(agent).await?;
        if old.fan_in_policy != agent.fan_in_policy {
            self.drop_barrier(&mut state, agent.id);
        }
        self.emit(Event::Updated(Entity::Agent(agent.id)));
        Ok(())
    }

    pub async fn set_fan_in_policy(
        &self,
        id: AgentId,
        policy: core_domain::FanInPolicy,
    ) -> AppResult<()> {
        let mut state = self.state.lock().await;
        if state.active.values().any(|run| run.agent == id) {
            return Err(busy());
        }
        let mut agent = self.get_agent(id).await?;
        if agent.fan_in_policy != policy {
            agent.fan_in_policy = policy;
            self.repo.update_agent(&agent).await?;
            self.drop_barrier(&mut state, id);
            self.emit(Event::Updated(Entity::Agent(id)));
        }
        Ok(())
    }

    pub async fn update_agent_position(&self, id: AgentId, x: f32, y: f32) -> AppResult<()> {
        validate_position(x, y)?;
        self.repo.update_agent_position(id, x, y).await?;
        self.emit(Event::AgentPositionUpdated { agent_id: id, x, y });
        Ok(())
    }

    pub async fn delete_agent(&self, id: AgentId) -> AppResult<()> {
        let mut state = self.state.lock().await;
        if state.active.values().any(|run| run.agent == id) {
            return Err(busy());
        }
        self.repo.delete_agent(id).await?;
        self.prune_barriers(&mut state, |a, b, _| a == id || b == id);
        state.last.remove(&id);
        self.invalidate(&mut state, |p| {
            p.source_agent_id == id || p.target_agent_id == id
        });
        self.emit(Event::Deleted(Entity::Agent(id)));
        Ok(())
    }

    /// Importing never starts a run, forwards a message or binds a vendor ID.
    pub async fn import_chats(
        &self,
        agent_id: AgentId,
        archive: &storage::history::Archive,
        selected: &[usize],
    ) -> AppResult<storage::history::ImportResult> {
        let mut unique = HashSet::new();
        let selected: Vec<_> = selected
            .iter()
            .copied()
            .filter(|i| unique.insert(*i))
            .map(|i| {
                archive
                    .chats
                    .get(i)
                    .ok_or_else(|| AppError::Validation("Invalid chat selection".into()))
            })
            .collect::<AppResult<_>>()?;
        if selected.is_empty() {
            return Err(AppError::Validation("Select at least one chat.".into()));
        }
        for chat in &selected {
            validate_text(&chat.title)?;
            for entry in &chat.entries {
                if !matches!(
                    entry.role,
                    core_domain::MessageRole::User | core_domain::MessageRole::Assistant
                ) {
                    return Err(AppError::Validation("Unsupported message role".into()));
                }
                validate_text(&entry.text)?;
            }
        }
        let _guard = self.state.lock().await;
        let agent = self.get_agent(agent_id).await?;
        if storage::history::Source::for_agent(agent.provider_kind) != archive.source {
            return Err(AppError::Validation(
                "Select an agent matching the archive provider.".into(),
            ));
        }
        let result = self
            .repo
            .import_chats(agent_id, &selected, now_ms()?)
            .await?;
        if !result.created.is_empty() {
            self.emit(Event::ChatsImported {
                agent_id,
                count: result.created.len(),
            });
        }
        Ok(result)
    }

    pub async fn fork_chat(
        &self,
        source: ChatId,
        through: core_domain::MessageId,
    ) -> AppResult<ChatThread> {
        let _guard = self.state.lock().await;
        let parent = self.get_chat(source).await?;
        let branch = ChatThread {
            id: ChatId(Uuid::now_v7()),
            agent_id: parent.agent_id,
            title: format!(
                "Fork · {}",
                parent.title.chars().take(90).collect::<String>()
            ),
            external_thread_id: None,
            created_at: now_ms()?,
        };
        self.repo.fork_chat(source, through, &branch).await?;
        self.emit(Event::Created(Entity::Chat(branch.id)));
        Ok(branch)
    }

    pub async fn create_chat(&self, agent_id: AgentId, title: &str) -> AppResult<ChatThread> {
        let _guard = self.state.lock().await;
        self.repo.get_agent(agent_id).await?;
        self.new_chat(agent_id, title).await
    }

    // Caller owns the admission lock, including when routing to a new chat.
    pub(super) async fn new_chat(&self, agent_id: AgentId, title: &str) -> AppResult<ChatThread> {
        validate_text(title)?;
        let chat = ChatThread {
            id: ChatId(Uuid::now_v7()),
            agent_id,
            title: title.trim().into(),
            external_thread_id: None,
            created_at: now_ms()?,
        };
        self.repo.create_chat(&chat).await?;
        self.emit(Event::Created(Entity::Chat(chat.id)));
        Ok(chat)
    }

    pub async fn get_chat(&self, id: ChatId) -> AppResult<ChatThread> {
        self.repo.get_chat(id).await
    }
    pub async fn chat_directory(&self) -> AppResult<Vec<(ChatThread, ChatPreferences)>> {
        self.repo.chat_directory().await
    }
    pub async fn change_chat(&self, id: ChatId, change: ChatChange) -> AppResult<()> {
        let state = self.state.lock().await;
        match &change {
            ChatChange::Model(model) => {
                state.ensure_idle(id)?;
                if let Some(model) = model {
                    validate_text(&model.0)?;
                }
            }
            ChatChange::Group(ChatGroup::Folder(name)) => {
                validate_text(name)?;
                if name.chars().count() > 100 || name.contains(char::is_control) {
                    return Err(AppError::Validation(
                        "Use a folder name of up to 100 characters.".into(),
                    ));
                }
            }
            ChatChange::Group(ChatGroup::Project(ws)) => {
                self.get_workspace(*ws).await?;
            }
            _ => {}
        }
        self.repo.change_chat(id, &change).await?;
        self.emit(Event::Updated(Entity::Chat(id)));
        Ok(())
    }
    pub async fn list_chats(&self, agent: AgentId) -> AppResult<Vec<ChatThread>> {
        self.repo.list_chats(agent).await
    }
    pub async fn load_settings(&self) -> AppResult<core_domain::AppSettings> {
        self.repo.load_settings().await
    }

    pub async fn save_settings(&self, settings: &core_domain::AppSettings) -> AppResult<()> {
        self.repo.save_settings(settings).await
    }

    pub async fn draft_previews(&self) -> AppResult<Vec<(ChatId, String)>> {
        self.repo.draft_previews().await
    }

    pub async fn load_draft(&self, id: ChatId) -> AppResult<core_domain::ChatDraft> {
        self.repo.load_draft(id).await
    }

    /// A text-only update leaves the existing attachment bodies untouched.
    pub async fn save_draft(
        &self,
        id: ChatId,
        text: &str,
        files: Option<&[core_domain::Attachment]>,
    ) -> AppResult<()> {
        self.update_draft(id.into(), text, files).await.map(|_| ())
    }

    pub async fn get_message(&self, id: MessageId) -> AppResult<ChatMessage> {
        self.repo.get_message(id).await
    }
    pub async fn list_messages(&self, id: ChatId) -> AppResult<Vec<ChatMessage>> {
        self.repo.list_messages(id).await
    }
    pub async fn message_links(&self, id: ChatId) -> AppResult<Vec<storage::MessageLink>> {
        self.repo.message_links(id).await
    }

    pub async fn rename_chat(&self, id: ChatId, title: &str) -> AppResult<()> {
        validate_text(title)?;
        let _guard = self.state.lock().await;
        let mut chat = self.get_chat(id).await?;
        chat.title = title.trim().into();
        self.repo.update_chat(&chat).await?;
        self.emit(Event::Updated(Entity::Chat(id)));
        Ok(())
    }

    pub async fn delete_chat(&self, id: ChatId) -> AppResult<()> {
        let mut state = self.state.lock().await;
        state.ensure_idle(id)?;
        self.repo.delete_chat(id).await?;
        self.prune_chat(&mut state, id);
        self.invalidate(&mut state, |p| p.source_chat_id == id);
        self.emit(Event::Deleted(Entity::Chat(id)));
        Ok(())
    }

    pub async fn create_edge(
        &self,
        source: AgentId,
        target: AgentId,
        mode: EdgeMode,
        template: Option<String>,
    ) -> AppResult<AgentEdge> {
        self.create_edge_with_format(
            source,
            target,
            mode,
            template,
            core_domain::HandoffFormat::FullText,
        )
        .await
    }

    pub async fn create_edge_with_format(
        &self,
        source: AgentId,
        target: AgentId,
        mode: EdgeMode,
        template: Option<String>,
        format: core_domain::HandoffFormat,
    ) -> AppResult<AgentEdge> {
        let mut state = self.state.lock().await;
        let edge = self
            .create_edge_locked(source, target, mode, template, format)
            .await?;
        self.add_expected(&mut state, &edge);
        Ok(edge)
    }

    pub(super) async fn create_edge_locked(
        &self,
        source: AgentId,
        target: AgentId,
        mode: EdgeMode,
        template: Option<String>,
        handoff_format: core_domain::HandoffFormat,
    ) -> AppResult<AgentEdge> {
        let workspace_id = self.check_edge(source, target, None).await?;
        let edge = AgentEdge {
            handoff_format,
            id: EdgeId(Uuid::now_v7()),
            workspace_id,
            source_agent_id: source,
            target_agent_id: target,
            mode,
            transform_template: template,
            created_at: now_ms()?,
        };
        self.repo.create_edge(&edge).await?;
        self.emit(Event::Created(Entity::Edge(edge.id)));
        Ok(edge)
    }

    async fn check_edge(
        &self,
        source: AgentId,
        target: AgentId,
        replace: Option<EdgeId>,
    ) -> AppResult<Option<WorkspaceId>> {
        let a = self.repo.get_agent(source).await?;
        let b = self.repo.get_agent(target).await?;
        let mut edges = self.repo.list_all_edges().await?;
        edges.retain(|edge| Some(edge.id) != replace);
        if edges
            .iter()
            .any(|edge| (edge.source_agent_id, edge.target_agent_id) == (source, target))
        {
            return Err(AppError::Graph("duplicate connection".into()));
        }
        if would_create_cycle(&edges, source, target) {
            return Err(AppError::Graph("edge would create a cycle".into()));
        }
        Ok((a.workspace_id == b.workspace_id).then_some(a.workspace_id))
    }

    pub async fn get_edge(&self, id: EdgeId) -> AppResult<AgentEdge> {
        self.repo.get_edge(id).await
    }
    pub async fn list_edges(&self, workspace: WorkspaceId) -> AppResult<Vec<AgentEdge>> {
        self.repo.list_edges(workspace).await
    }

    pub async fn update_edge(&self, mut edge: AgentEdge) -> AppResult<AgentEdge> {
        let mut state = self.state.lock().await;
        let old = self.get_edge(edge.id).await?;
        edge.workspace_id = self
            .check_edge(edge.source_agent_id, edge.target_agent_id, Some(edge.id))
            .await?;
        edge.created_at = old.created_at;
        self.repo.update_edge(&edge).await?;
        if old != edge {
            self.invalidate(&mut state, |p| p.edge_id == edge.id);
            self.prune_barriers(&mut state, |_, _, id| id == edge.id);
            self.add_expected(&mut state, &edge);
        }
        self.emit(Event::Updated(Entity::Edge(edge.id)));
        Ok(edge)
    }

    pub async fn delete_edge(&self, id: EdgeId) -> AppResult<()> {
        let mut state = self.state.lock().await;
        self.repo.delete_edge(id).await?;
        self.prune_barriers(&mut state, |_, _, edge| edge == id);
        self.invalidate(&mut state, |p| p.edge_id == id);
        self.emit(Event::Deleted(Entity::Edge(id)));
        Ok(())
    }

    pub async fn refresh_models(&self, agent_id: AgentId) -> AppResult<Vec<ModelDescriptor>> {
        let agent = self.get_agent(agent_id).await?;
        require_connection(&agent)?;
        if let AuthMode::ApiKey { secret_key_name } = &agent.auth_mode {
            return self
                .fetch_api_models(
                    core_domain::ApiServiceId::from_key(secret_key_name)?,
                    Some(&agent),
                )
                .await;
        }
        let models = self.provider(&agent).await?.list_models().await?;
        self.repo
            .cache_agent_models(&agent, &models, now_ms()?)
            .await?;
        self.emit(Event::ModelsUpdated {
            agent_id,
            models: models.as_slice().into(),
        });
        Ok(models)
    }

    pub async fn load_cached_models(&self, agent_id: AgentId) -> AppResult<Vec<ModelDescriptor>> {
        let agent = self.get_agent(agent_id).await?;
        self.repo.load_agent_models(&agent).await
    }

    pub async fn open_login_browser(&self, agent_id: AgentId) -> AppResult<()> {
        let agent = self.get_agent(agent_id).await?;
        let report = |stage| self.emit(Event::LoginProgress { agent_id, stage });
        // Do not reuse a cached API model or credential for an existing subscription agent.
        // Commit the switch only after successful native authentication.
        if matches!(
            agent.provider_kind,
            ProviderKind::Gemini | ProviderKind::ClaudeDesktop
        ) && matches!(agent.auth_mode, AuthMode::OAuth { .. })
        {
            let mut connection = agent.clone();
            connection.auth_mode = AuthMode::Subscription {
                session: core_domain::SessionState::Ready,
            };
            connection.selected_model = None;
            self.provider(&connection)
                .await?
                .login_with_progress(&report)
                .await?;
            report(providers::LoginStage::LoadingModels);
            let state = self.state.lock().await;
            let mut latest = self.get_agent(agent_id).await?;
            if latest.auth_mode != agent.auth_mode
                || latest.provider_kind != agent.provider_kind
                || state.active.values().any(|run| run.agent == agent_id)
                || self
                    .list_chats(agent_id)
                    .await?
                    .iter()
                    .any(|chat| chat.external_thread_id.is_some())
            {
                return Err(AppError::Validation(
                    "Agent changed or has bound chats. Create a new subscription agent.".into(),
                ));
            }
            latest.auth_mode = connection.auth_mode;
            latest.selected_model = None;
            self.repo.update_agent(&latest).await?;
            self.emit(Event::Updated(Entity::Agent(agent_id)));
            return Ok(());
        }
        self.provider(&agent)
            .await?
            .login_with_progress(&report)
            .await?;
        report(providers::LoginStage::LoadingModels);
        self.session(&agent, core_domain::SessionState::Ready).await
    }

    pub async fn logout_agent(&self, agent_id: AgentId) -> AppResult<()> {
        let agent = self.get_agent(agent_id).await?;
        self.provider(&agent).await?.logout().await?;
        self.repo.cache_agent_models(&agent, &[], now_ms()?).await?;
        self.session(&agent, core_domain::SessionState::Disconnected)
            .await
    }

    async fn session(&self, agent: &AgentConfig, new: core_domain::SessionState) -> AppResult<()> {
        let _guard = self.state.lock().await;
        let mut latest = self.get_agent(agent.id).await?;
        if latest.provider_kind != agent.provider_kind {
            return Ok(());
        }
        let session = match (&agent.auth_mode, &mut latest.auth_mode) {
            (
                AuthMode::OAuth { account_key: a, .. },
                AuthMode::OAuth {
                    account_key: b,
                    session,
                },
            ) if a == b => session,
            (AuthMode::Subscription { .. }, AuthMode::Subscription { session }) => session,
            _ => return Ok(()),
        };
        if *session != new {
            *session = new;
            self.repo.update_agent(&latest).await?;
            self.emit(Event::Updated(Entity::Agent(agent.id)));
        }
        Ok(())
    }

    pub async fn agent_usage(&self, agent_id: AgentId) -> AppResult<providers::usage::Usage> {
        let agent = self.get_agent(agent_id).await?;
        require_connection(&agent)?;
        let provider = self.provider(&agent).await?;
        tokio::time::timeout(std::time::Duration::from_secs(25), provider.usage())
            .await
            .map_err(|_| AppError::Provider("Quota check timed out".into()))?
    }

    pub async fn agent_health(&self, agent_id: AgentId) -> AppResult<ProviderHealth> {
        let agent = self.get_agent(agent_id).await?;
        if require_connection(&agent).is_err() {
            return Ok(ProviderHealth::AwaitingManualLogin);
        }
        let health = self.provider(&agent).await?.health().await;
        match health {
            ProviderHealth::Ready => {
                self.session(&agent, core_domain::SessionState::Ready)
                    .await?
            }
            ProviderHealth::AwaitingManualLogin => {
                self.session(&agent, core_domain::SessionState::AwaitingManualLogin)
                    .await?
            }
            ProviderHealth::Unavailable => {
                self.session(&agent, core_domain::SessionState::Disconnected)
                    .await?
            }
        }
        Ok(health)
    }

    pub async fn graph_snapshot(&self, scope: GraphScope) -> AppResult<GraphSnapshot> {
        let state = self.state.lock().await;
        let (workspaces, agents, edges) = match scope {
            GraphScope::Project(id) => (
                vec![self.get_workspace(id).await?],
                self.list_agents(id).await?,
                self.list_edges(id).await?,
            ),
            GraphScope::AllProjects => (
                self.list_workspaces().await?,
                self.repo.list_all_agents().await?,
                self.repo.list_all_edges().await?,
            ),
        };
        let visible: HashSet<_> = edges.iter().map(|e| e.id).collect();
        let mut pending_approvals = state.approvals();
        pending_approvals.retain(|p| visible.contains(&p.edge_id));
        let mut states = state.last.to_owned();
        for p in &pending_approvals {
            states.insert(
                p.source_agent_id,
                RunState::PendingApproval {
                    edge_id: p.edge_id,
                    source_message_id: p.source_message_id,
                },
            );
        }
        for run in state.active.values() {
            states.insert(run.agent, RunState::Streaming);
        }
        let nodes: Vec<_> = agents
            .into_iter()
            .map(|agent| GraphNode {
                state: states.remove(&agent.id).unwrap_or(RunState::Idle),
                agent,
            })
            .collect();
        let runs = state
            .active
            .iter()
            .filter(|(_, r)| {
                scope == GraphScope::AllProjects || scope == GraphScope::Project(r.workspace)
            })
            .map(|(&chat_id, r)| crate::LiveRun {
                chat_id,
                run_id: r.run_id,
                incoming: r.incoming.filter(|id| visible.contains(id)),
                queued: r
                    .queue
                    .iter()
                    .map(|item| item.edge.id)
                    .filter(|id| visible.contains(id))
                    .collect(),
            })
            .collect();
        let mut knowledge_bases = self.list_knowledge_bases().await?;
        let mut kb_agent_links = self.repo.knowledge_links(None).await?;
        let mut kb_counts = self.repo.knowledge_counts().await?;
        if let GraphScope::Project(ws) = scope {
            knowledge_bases.retain(|c| c.workspace_id.is_none_or(|id| id == ws));
            let ids: HashSet<_> = knowledge_bases.iter().map(|c| c.id).collect();
            let agents: HashSet<_> = nodes.iter().map(|n: &GraphNode| n.agent.id).collect();
            kb_agent_links
                .retain(|l| ids.contains(&l.collection_id) && agents.contains(&l.agent_id));
            kb_counts.retain(|id, _| ids.contains(id));
        }
        let fan_in_waiting = nodes
            .iter()
            .filter_map(|node| {
                state
                    .barriers
                    .get(&node.agent.id)
                    .map(|b| b.status(node.agent.id))
            })
            .collect();
        let visible: HashSet<_> = nodes.iter().map(|n| n.agent.id).collect();
        let verification_approvals = self
            .checks
            .lock()
            .await
            .values()
            .filter(|(v, _)| visible.contains(&v.agent_id))
            .map(|(v, _)| v.clone())
            .collect();
        Ok(GraphSnapshot {
            verification_approvals,
            fan_in_waiting,
            knowledge_bases,
            kb_agent_links,
            kb_counts,
            runs,
            workspaces,
            nodes,
            edges,
            approval_previews: pending_approvals
                .iter()
                .filter_map(|p| {
                    let id = p.source_message_id;
                    state
                        .pending
                        .get(&(id, p.edge_id))
                        .map(|(_, text)| (id, text.clone()))
                })
                .collect(),
            pending_approvals,
        })
    }
}

pub(super) fn require_connection(agent: &AgentConfig) -> AppResult<()> {
    if let AuthMode::Subscription { session } = &agent.auth_mode {
        if *session != core_domain::SessionState::Ready {
            return Err(AppError::Auth(
                "Connect this agent with Login first.".into(),
            ));
        }
    }
    Ok(())
}
