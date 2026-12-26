use crate::{
    catalog::busy, ApprovalDecision, MeshOrchestrator, OrchestratorEvent as Event, PendingApproval,
    State,
};
use core_domain::{contains_credentials, FanInPolicy, HandoffFormat};
use core_domain::{
    AgentEdge, AgentId, AppError, AppResult, ChatId, EdgeId, EdgeMode, MessageId, MessageOrigin,
    RunId,
};
use std::collections::VecDeque;

const BRIEF_LIMIT: usize = 1500;

fn clean_name(name: &str) -> String {
    if contains_credentials(name) {
        return "Agent".into();
    }
    name.chars()
        .filter(|c| !c.is_control() && !matches!(c, '[' | ']'))
        .take(80)
        .collect()
}

fn structured_brief(text: &str) -> String {
    let labels = ["Task", "Output", "Decisions", "Constraints", "Open Issues"];
    let mut parts: [String; 5] = Default::default();
    let mut section = 1;
    for raw in text.lines().filter(|s| !contains_credentials(s)) {
        let line = raw.trim().trim_start_matches(['#', '*', '-', ' ']).trim();
        if line.is_empty() {
            continue;
        }
        let (head, tail) = line.split_once(':').unwrap_or((line, ""));
        let heading = match head.trim_matches(['*', ' ']).to_lowercase().as_str() {
            "task" | "goal" | "завдання" | "мета" => Some(0),
            "output" | "result" | "результат" => Some(1),
            "decisions" | "decision" | "рішення" => Some(2),
            "constraints" | "constraint" | "обмеження" => Some(3),
            "open issues" | "issues" | "відкриті питання" => Some(4),
            _ => None,
        };
        let mut body = line;
        if let Some(i) = heading {
            section = i;
            body = tail.trim_start_matches(['*', ' ']);
        }
        if body.is_empty() {
            continue;
        }
        let lower = body.to_lowercase();
        let i = if heading.is_some() {
            section
        } else if body.ends_with('?') || lower.contains("todo") {
            4
        } else if lower.contains("must ") || lower.contains("never ") || lower.contains("не можна")
        {
            3
        } else if lower.contains("decided") || lower.contains("виріш") {
            2
        } else {
            section
        };
        const SECTION_LIMITS: [usize; 5] = [185, 485, 220, 200, 165];
        let limit = SECTION_LIMITS[i];
        let part = &mut parts[i];
        let remaining = limit.saturating_sub(part.chars().count());
        if remaining < 3 {
            continue;
        }
        if !part.is_empty() {
            part.push(' ');
        }
        part.extend(body.chars().take(limit - part.chars().count()));
    }
    labels
        .into_iter()
        .zip(parts)
        .map(|(label, value)| format!("{label}: {}", if value.is_empty() { "—" } else { &value }))
        .collect::<Vec<_>>()
        .join("\n")
}

fn edge_prompt(edge: &AgentEdge, message: &core_domain::ChatMessage, name: &str) -> String {
    if edge.handoff_format == HandoffFormat::FullText {
        return render_forwarded_prompt(edge.transform_template.as_deref(), &message.content, name);
    }
    let name = clean_name(name);
    let tag = format!(
        "[Source: {name} · msg {}]",
        &message.id.0.simple().to_string()[24..]
    );
    let body = structured_brief(&message.content);
    let prompt = render_forwarded_prompt(edge.transform_template.as_deref(), &body, &name);
    let content: String = prompt
        .chars()
        .take(BRIEF_LIMIT - tag.chars().count() - 2)
        .collect();
    format!("{content}\n\n{tag}")
}

pub(super) struct QueuedForward {
    message: MessageId,
    pub(super) edge: AgentEdge,
    hop: u8,
}

/// Substitute only placeholders in the template, never those inside user text.
pub fn render_forwarded_prompt(
    template: Option<&str>,
    content: &str,
    source_agent_name: &str,
) -> String {
    let Some(mut rest) = template else {
        return content.to_owned();
    };
    let mut rendered = String::with_capacity(rest.len());
    while let Some((before, after)) = rest.split_once("{{") {
        rendered.push_str(before);
        if let Some(tail) = after.strip_prefix("content}}") {
            rendered.push_str(content);
            rest = tail;
        } else if let Some(tail) = after.strip_prefix("source_agent}}") {
            rendered.push_str(source_agent_name);
            rest = tail;
        } else {
            rendered.push_str("{{");
            rest = after;
        }
    }
    rendered.push_str(rest);
    rendered
}

impl State {
    pub(super) fn approvals(&self) -> Vec<PendingApproval> {
        let mut approvals: Vec<_> = self
            .pending
            .values()
            .map(|(approval, _)| *approval)
            .collect();
        approvals.sort_unstable_by_key(|p| (p.source_message_id.0, p.edge_id.0));
        approvals
    }
}

impl MeshOrchestrator {
    pub async fn list_pending_approvals(&self) -> Vec<PendingApproval> {
        self.state.lock().await.approvals()
    }

    pub(super) fn invalidate(&self, state: &mut State, matches: impl Fn(&PendingApproval) -> bool) {
        state.pending.retain(|_, (approval, _)| {
            if !matches(approval) {
                return true;
            }
            self.emit(Event::PendingApprovalResolved {
                approval: *approval,
                decision: ApprovalDecision::Invalidated,
            });
            false
        });
    }

    pub async fn reject_forwarding(
        &self,
        source_message_id: MessageId,
        edge_id: EdgeId,
    ) -> AppResult<()> {
        let mut state = self.state.lock().await;
        let (approval, _) = state
            .pending
            .remove(&(source_message_id, edge_id))
            .ok_or_else(|| AppError::NotFound("pending approval".into()))?;
        self.emit(Event::PendingApprovalResolved {
            approval,
            decision: ApprovalDecision::Rejected,
        });
        Ok(())
    }

    pub async fn approve_forwarding(
        &self,
        source_message_id: MessageId,
        edge_id: EdgeId,
        target_chat_id: Option<ChatId>,
    ) -> AppResult<Option<RunId>> {
        let mut state = self.state.lock().await;
        let key = (source_message_id, edge_id);
        let Some(approval) = state.pending.get(&key).map(|(approval, _)| *approval) else {
            if state.barriers.values().any(|b| b.has_delivery(key))
                || self
                    .repo
                    .delivery_exists(source_message_id, edge_id)
                    .await?
            {
                return Ok(None);
            }
            return Err(AppError::NotFound("pending approval".into()));
        };
        let edge = self.get_edge(edge_id).await?;
        if edge.mode != EdgeMode::RequireApproval
            || edge.source_agent_id != approval.source_agent_id
            || edge.target_agent_id != approval.target_agent_id
        {
            return Err(AppError::Graph("approval no longer matches edge".into()));
        }
        // Keep the approval on validation, provider resolution or storage failure.
        let result = self
            .deliver(
                &mut state,
                source_message_id,
                &edge,
                target_chat_id,
                approval.hop,
            )
            .await?;
        state.pending.remove(&key);
        self.emit(Event::PendingApprovalResolved {
            approval,
            decision: ApprovalDecision::Approved,
        });
        Ok(result)
    }

    /// Explicit composer delivery. Never silently queue an instruction behind
    /// another run, or substitute a different answer for an approved one.
    pub async fn handoff(
        &self,
        composer: impl Into<crate::DraftKey>,
        target: AgentId,
        target_chat: Option<ChatId>,
        instruction: &str,
        files: Vec<core_domain::Attachment>,
        approved: Option<(MessageId, EdgeId)>,
    ) -> AppResult<ChatId> {
        let composer = composer.into();
        let source_chat = composer.chat;
        crate::validate_text(instruction)?;
        core_domain::validate_attachments(&files)?;
        let mut state = self.state.lock().await;
        if state.active.contains_key(&source_chat) {
            return Err(busy());
        }
        let source = self.get_chat(source_chat).await?.agent_id;
        let answer = self
            .repo
            .latest_assistant(source_chat)
            .await?
            .ok_or_else(|| {
                AppError::Validation("Wait for an assistant reply before handing off.".into())
            })?;
        let agent = self.get_agent(target).await?;
        let destination = match target_chat {
            Some(id) => Some(self.get_chat(id).await?),
            None => self.repo.latest_chat(target).await?,
        };
        if let Some(chat) = &destination {
            if chat.agent_id != target {
                return Err(AppError::Graph("incorrect destination agent".into()));
            }
            if state.active.contains_key(&chat.id) {
                return Err(busy());
            }
        }
        let existing = self
            .repo
            .list_outgoing_edges(source)
            .await?
            .into_iter()
            .find(|e| e.target_agent_id == target);
        let edge = match existing {
            Some(edge) => edge,
            None if approved.is_none() => {
                self.create_edge_locked(
                    source,
                    target,
                    EdgeMode::Manual,
                    None,
                    HandoffFormat::FullText,
                )
                .await?
            }
            None => return Err(AppError::Graph("approval route changed".into())),
        };
        let key = (answer.id, edge.id);
        if state.buffered(target, key) || self.repo.delivery_exists(answer.id, edge.id).await? {
            return Err(AppError::Validation(
                "This reply was already sent to that agent.".into(),
            ));
        }
        let approval = if edge.mode == EdgeMode::RequireApproval {
            if approved != Some(key) {
                return Err(AppError::Validation(
                    "Approve this handoff before sending.".into(),
                ));
            }
            Some(
                state
                    .pending
                    .get(&key)
                    .map(|(p, _)| *p)
                    .ok_or_else(|| AppError::NotFound("pending approval".into()))?,
            )
        } else if approved.is_some() {
            return Err(AppError::Graph("approval route changed".into()));
        } else {
            None
        };
        let chat = match destination {
            Some(chat) => chat,
            None => self.new_chat(target, &agent.name).await?,
        };
        let id = chat.id;
        let name = self.get_agent(source).await?.name;
        let content = if edge.handoff_format == HandoffFormat::StructuredBrief {
            edge_prompt(&edge, &answer, &name)
        } else {
            answer.content
        };
        let prompt = format!(
            "Context from {name}:\n{}\n\nInstruction:\n{}",
            content,
            instruction.trim()
        );
        let origin = MessageOrigin::Forwarded {
            source_message_id: answer.id,
            source_edge_id: edge.id,
        };
        let hop = approval.map_or(1, |p| p.hop.saturating_add(1));
        self.start(
            &mut state,
            agent,
            chat,
            crate::runs::UserInput {
                extra_sources: Vec::new(),
                composer: Some(composer),
                prompt,
                files,
            },
            origin,
            hop,
        )
        .await?
        .ok_or_else(|| AppError::Validation("This reply has already been delivered.".into()))?;
        if let Some(approval) = approval {
            state.pending.remove(&key);
            self.emit(Event::PendingApprovalResolved {
                approval,
                decision: ApprovalDecision::Approved,
            });
        }
        Ok(id)
    }

    pub async fn forward_message(
        &self,
        source_message_id: MessageId,
        edge_id: EdgeId,
        target_chat_id: Option<ChatId>,
    ) -> AppResult<Option<RunId>> {
        let mut state = self.state.lock().await;
        let edge = self.get_edge(edge_id).await?;
        if edge.mode != EdgeMode::Manual {
            return Err(AppError::Validation(
                "manual forwarding requires a manual edge".into(),
            ));
        }
        self.deliver(&mut state, source_message_id, &edge, target_chat_id, 0)
            .await
    }

    pub(super) async fn routes(
        &self,
        state: &mut State,
        source_agent_id: AgentId,
        message: &core_domain::ChatMessage,
        hop: u8,
    ) -> Vec<AgentEdge> {
        let source_message_id = message.id;
        let mut preview = None;
        let Ok(edges) = self.repo.list_outgoing_edges(source_agent_id).await else {
            self.routing_failed(source_message_id, None);
            return Vec::new();
        };
        let mut automatic = Vec::new();
        for edge in edges {
            match edge.mode {
                EdgeMode::Manual => {}
                EdgeMode::RequireApproval => {
                    let approval = PendingApproval {
                        source_message_id,
                        edge_id: edge.id,
                        source_chat_id: message.chat_id,
                        source_agent_id,
                        target_agent_id: edge.target_agent_id,
                        hop,
                    };
                    // Share a bounded excerpt across fan-out edges, even for off-screen chats.
                    let excerpt = preview.get_or_insert_with(|| {
                        let mut chars = message.content.chars();
                        let mut text: String = chars.by_ref().take(159).collect();
                        if let Some(last) = chars.next() {
                            text.push(if chars.next().is_some() { '…' } else { last });
                        }
                        std::sync::Arc::<str>::from(text)
                    });
                    state
                        .pending
                        .insert((source_message_id, edge.id), (approval, excerpt.clone()));
                    self.emit(Event::PendingApprovalCreated { approval });
                }
                EdgeMode::Auto { .. } if edge.mode.allows_auto_delivery(hop) => {
                    automatic.push(edge)
                }
                EdgeMode::Auto { .. } => {}
            }
        }
        automatic
    }

    fn routing_failed(&self, source_message_id: MessageId, edge_id: Option<EdgeId>) {
        tracing::warn!(%source_message_id, "Message routing failed");
        self.emit(Event::RoutingFailed {
            source_message_id,
            edge_id,
        });
    }

    pub(super) async fn dispatch_auto(&self, message: MessageId, edges: Vec<AgentEdge>, hop: u8) {
        // Only admission is serialized. Each accepted generation runs independently.
        for edge in edges {
            let mut state = self.state.lock().await;
            if self
                .auto(&mut state, message, &edge, None, hop)
                .await
                .is_err()
            {
                self.routing_failed(message, Some(edge.id));
            }
        }
    }

    // Transfer the queue to the next accepted run. Skip invalidated or duplicate
    // deliveries without losing the rest or waking every waiter on every commit.
    pub(super) async fn resume_queue(
        &self,
        state: &mut State,
        chat: ChatId,
        mut queue: VecDeque<QueuedForward>,
    ) {
        while let Some(item) = queue.pop_front() {
            match self
                .auto(state, item.message, &item.edge, Some(chat), item.hop)
                .await
            {
                Ok(Some(_)) => {
                    if let Some(run) = state.active.get_mut(&chat) {
                        run.queue = queue;
                    }
                    return;
                }
                Ok(None) => continue,
                Err(_) => self.routing_failed(item.message, Some(item.edge.id)),
            }
        }
    }

    async fn auto(
        &self,
        state: &mut State,
        message: MessageId,
        edge: &AgentEdge,
        chat: Option<ChatId>,
        hop: u8,
    ) -> AppResult<Option<RunId>> {
        // An edit or deletion while waiting must not silently redirect content.
        if self.get_edge(edge.id).await? != *edge {
            return Err(AppError::Graph("routing edge changed".into()));
        }
        self.deliver(state, message, edge, chat, hop).await
    }

    async fn deliver(
        &self,
        state: &mut State,
        source_message_id: MessageId,
        edge: &AgentEdge,
        target_chat_id: Option<ChatId>,
        hop: u8,
    ) -> AppResult<Option<RunId>> {
        let message = self.repo.get_message(source_message_id).await?;
        let source_chat = self.get_chat(message.chat_id).await?;
        if source_chat.agent_id != edge.source_agent_id {
            return Err(AppError::Graph(
                "message does not belong to source agent".into(),
            ));
        }
        let source = self.get_agent(edge.source_agent_id).await?;
        let target = self.get_agent(edge.target_agent_id).await?;
        let key = (source_message_id, edge.id);
        if state.buffered(target.id, key)
            || self
                .repo
                .delivery_exists(source_message_id, edge.id)
                .await?
        {
            return Ok(None);
        }
        let wait = target.fan_in_policy == FanInPolicy::WaitForAllUpstream
            && edge.mode != EdgeMode::Manual;
        let target_chat_id = target_chat_id.or_else(|| {
            if wait {
                state.barrier_chat(target.id)
            } else {
                None
            }
        });
        let chat = match target_chat_id {
            Some(id) => self.get_chat(id).await?,
            None => match self.repo.latest_chat(target.id).await? {
                Some(chat) => chat,
                None => self.new_chat(target.id, &target.name).await?,
            },
        };
        if chat.agent_id != target.id {
            return Err(AppError::Graph(
                "chat does not belong to target agent".into(),
            ));
        }
        let source_edge_id = edge.id;
        if let Some(run) = state.active.get_mut(&chat.id) {
            if matches!(edge.mode, EdgeMode::Auto { .. }) {
                run.queue.push_back(QueuedForward {
                    message: source_message_id,
                    edge: edge.to_owned(),
                    hop,
                });
                self.emit(Event::ForwardingQueued {
                    source_message_id,
                    edge_id: source_edge_id,
                    target_chat_id: chat.id,
                });
                return Ok(None);
            }
            return Err(busy());
        }
        let prompt = edge_prompt(edge, &message, &source.name);
        if wait {
            let route = PendingApproval {
                source_message_id,
                edge_id: edge.id,
                source_chat_id: source_chat.id,
                source_agent_id: source.id,
                target_agent_id: target.id,
                hop,
            };
            return self
                .buffer_input(
                    state,
                    target,
                    chat,
                    crate::fan_in::Arrival {
                        route,
                        name: clean_name(&source.name),
                        prompt,
                    },
                )
                .await;
        }
        self.launch_forward(state, target, chat, prompt, &[key], hop)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_not_recursive() {
        assert_eq!(render_forwarded_prompt(None, "abc", "x"), "abc");
        assert_eq!(
            render_forwarded_prompt(
                Some("{{source_agent}} {{unknown}} {{content}}{{content}}"),
                "{{source_agent}}",
                "{{content}}"
            ),
            "{{content}} {{unknown}} {{source_agent}}{{source_agent}}"
        );
    }
}
