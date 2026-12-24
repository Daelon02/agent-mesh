use crate::{
    now_ms, validate_text, Entity, GraphNode, GraphScope, GraphSnapshot, MeshOrchestrator,
    OrchestratorEvent as Event, State,
};
use core_domain::{
    would_create_cycle, AgentConfig, AgentEdge, AgentId, AppError, AppResult, AuthChannel,
    AuthMode, ChatId, ChatMessage, ChatThread, EdgeId, EdgeMode, ModelDescriptor, ProviderKind,
    RunState, Workspace, WorkspaceId,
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
        )
    ) {
        return Err(AppError::Validation(
            "unsupported provider or channel".into(),
        ));
    }
    match &agent.auth_mode {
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
        state.last.retain(|agent, _| !agents.contains(agent));
        self.invalidate(&mut state, |p| {
            agents.contains(&p.source_agent_id) || agents.contains(&p.target_agent_id)
        });
        self.emit(Event::Deleted(Entity::Workspace(id)));
        Ok(())
    }

    pub async fn create_agent(&self, agent: &AgentConfig) -> AppResult<()> {
        validate_agent(agent)?;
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
        let state = self.state.lock().await;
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
        self.emit(Event::Updated(Entity::Agent(agent.id)));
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
        state.last.remove(&id);
        self.invalidate(&mut state, |p| {
            p.source_agent_id == id || p.target_agent_id == id
        });
        self.emit(Event::Deleted(Entity::Agent(id)));
        Ok(())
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
    pub async fn list_chats(&self, agent: AgentId) -> AppResult<Vec<ChatThread>> {
        self.repo.list_chats(agent).await
    }
    pub async fn list_messages(&self, id: ChatId) -> AppResult<Vec<ChatMessage>> {
        self.repo.list_messages(id).await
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
        let _guard = self.state.lock().await;
        let workspace_id = self.check_edge(source, target, None).await?;
        let edge = AgentEdge {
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
        }
        self.emit(Event::Updated(Entity::Edge(edge.id)));
        Ok(edge)
    }

    pub async fn delete_edge(&self, id: EdgeId) -> AppResult<()> {
        let mut state = self.state.lock().await;
        self.repo.delete_edge(id).await?;
        self.invalidate(&mut state, |p| p.edge_id == id);
        self.emit(Event::Deleted(Entity::Edge(id)));
        Ok(())
    }

    pub async fn refresh_models(&self, agent_id: AgentId) -> AppResult<Vec<ModelDescriptor>> {
        let agent = self.get_agent(agent_id).await?;
        let models = self.provider(&agent)?.list_models().await?;
        self.repo
            .cache_models(
                agent.provider_kind,
                agent.auth_mode.channel(),
                agent.node_target,
                &models,
                now_ms()?,
            )
            .await?;
        self.emit(Event::ModelsUpdated {
            agent_id,
            models: models.as_slice().into(),
        });
        Ok(models)
    }

    pub async fn load_cached_models(&self, agent_id: AgentId) -> AppResult<Vec<ModelDescriptor>> {
        let agent = self.get_agent(agent_id).await?;
        self.repo
            .load_cached_models(
                agent.provider_kind,
                agent.auth_mode.channel(),
                agent.node_target,
            )
            .await
    }

    pub async fn open_login_browser(&self, agent_id: AgentId) -> AppResult<()> {
        self.provider(&self.get_agent(agent_id).await?)?
            .open_login_browser()
            .await
    }

    pub async fn agent_health(&self, agent_id: AgentId) -> AppResult<ProviderHealth> {
        Ok(self
            .provider(&self.get_agent(agent_id).await?)?
            .health()
            .await)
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
        let nodes = agents
            .into_iter()
            .map(|agent| GraphNode {
                state: states.remove(&agent.id).unwrap_or(RunState::Idle),
                agent,
            })
            .collect();
        Ok(GraphSnapshot {
            workspaces,
            nodes,
            edges,
            pending_approvals,
        })
    }
}
