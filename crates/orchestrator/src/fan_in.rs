//! Buffered rounds live under the same admission lock as chat queues and approvals.
use super::{
    Delivery, FanInWaiting, MeshOrchestrator, OrchestratorEvent as Event, PendingApproval, State,
};
use core_domain::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write;

pub(super) struct Arrival {
    pub route: PendingApproval,
    pub name: String,
    pub prompt: String,
}

pub(super) struct FanInBarrier {
    chat: ChatId,
    expected: HashMap<EdgeId, AgentId>,
    // A fast upstream can already submit the next round. Never overwrite an
    // earlier approved answer, and take at most one input per edge per run.
    inputs: HashMap<EdgeId, VecDeque<Arrival>>,
    keys: HashSet<Delivery>,
}

impl FanInBarrier {
    pub fn status(&self, target_agent_id: AgentId) -> FanInWaiting {
        FanInWaiting {
            target_agent_id,
            received: self.inputs.len(),
            expected: self.expected.len(),
        }
    }
    pub(super) fn has_delivery(&self, key: Delivery) -> bool {
        self.keys.contains(&key)
    }
    fn reindex(&mut self) {
        self.keys.clear();
        self.keys.extend(
            self.inputs
                .values()
                .flatten()
                .map(|a| (a.route.source_message_id, a.route.edge_id)),
        );
    }
}

impl State {
    pub(super) fn buffered(&self, target: AgentId, key: Delivery) -> bool {
        self.barriers
            .get(&target)
            .is_some_and(|b| b.has_delivery(key))
    }
    pub(super) fn barrier_chat(&self, target: AgentId) -> Option<ChatId> {
        self.barriers.get(&target).map(|b| b.chat)
    }
}

impl MeshOrchestrator {
    fn notify_barrier(&self, target_agent_id: AgentId, b: Option<&FanInBarrier>) {
        self.emit(Event::FanInUpdated {
            target_agent_id,
            received: b.map_or(0, |b| b.inputs.len()),
            expected: b.map_or(0, |b| b.expected.len()),
        });
    }

    pub(super) fn drop_barrier(&self, state: &mut State, target: AgentId) {
        if state.barriers.remove(&target).is_some() {
            self.notify_barrier(target, None);
        }
    }

    pub(super) fn add_expected(&self, state: &mut State, edge: &AgentEdge) {
        if edge.mode == EdgeMode::Manual {
            return;
        }
        if let Some(b) = state.barriers.get_mut(&edge.target_agent_id) {
            b.expected.insert(edge.id, edge.source_agent_id);
            self.notify_barrier(edge.target_agent_id, Some(b));
        }
    }

    pub(super) fn prune_barriers(
        &self,
        state: &mut State,
        removed: impl Fn(AgentId, AgentId, EdgeId) -> bool,
    ) {
        state.barriers.retain(|&target, b| {
            let n = b.expected.len();
            b.expected
                .retain(|&edge, source| !removed(*source, target, edge));
            if b.expected.len() == n {
                return true;
            }
            b.inputs.retain(|edge, _| b.expected.contains_key(edge));
            b.reindex();
            let keep = b.expected.len() >= 2 && !b.inputs.is_empty();
            self.notify_barrier(target, keep.then_some(b));
            keep
        });
    }

    pub(super) fn prune_chat(&self, state: &mut State, chat: ChatId) {
        state.barriers.retain(|&target, b| {
            b.inputs.retain(|_, queue| {
                queue.retain(|a| a.route.source_chat_id != chat);
                !queue.is_empty()
            });
            b.reindex();
            let keep = b.chat != chat && !b.inputs.is_empty();
            self.notify_barrier(target, keep.then_some(b));
            keep
        });
    }

    pub(super) async fn buffer_input(
        &self,
        state: &mut State,
        target: AgentConfig,
        chat: ChatThread,
        arrival: Arrival,
    ) -> AppResult<Option<RunId>> {
        let id = target.id;
        let edge = arrival.route.edge_id;
        let key = (arrival.route.source_message_id, edge);
        if let std::collections::hash_map::Entry::Vacant(slot) = state.barriers.entry(id) {
            let expected: HashMap<_, _> = self
                .repo
                .list_incoming_edges(id)
                .await?
                .into_iter()
                .filter(|e| e.mode != EdgeMode::Manual)
                .map(|e| (e.id, e.source_agent_id))
                .collect();
            if expected.len() < 2 {
                return self
                    .launch_forward(
                        state,
                        target,
                        chat,
                        arrival.prompt,
                        &[key],
                        arrival.route.hop,
                    )
                    .await;
            }
            slot.insert(FanInBarrier {
                chat: chat.id,
                expected,
                inputs: HashMap::new(),
                keys: HashSet::new(),
            });
        }
        let b = state
            .barriers
            .get_mut(&id)
            .ok_or_else(|| AppError::Graph("Missing input group".into()))?;
        if b.chat != chat.id || !b.expected.contains_key(&edge) {
            return Err(AppError::Graph(
                "Inputs must use the same target chat".into(),
            ));
        }
        if !b.keys.insert(key) {
            return Ok(None);
        }
        b.inputs.entry(edge).or_default().push_back(arrival);
        self.notify_barrier(id, Some(b));
        if b.inputs.len() < b.expected.len() {
            return Ok(None);
        }
        let result = self.flush_locked(state, id).await;
        // A failed approval remains in Inbox. Do not let a later flush bypass it.
        if result.is_err() && state.pending.contains_key(&key) {
            if let Some(b) = state.barriers.get_mut(&id) {
                b.keys.remove(&key);
                if let Some(q) = b.inputs.get_mut(&edge) {
                    q.pop_back();
                    if q.is_empty() {
                        b.inputs.remove(&edge);
                    }
                }
                self.notify_barrier(id, Some(b));
            }
        }
        result
    }

    pub async fn flush_fan_in_barrier(&self, target_agent_id: AgentId) -> AppResult<Option<RunId>> {
        let mut state = self.state.lock().await;
        self.flush_locked(&mut state, target_agent_id).await
    }

    async fn flush_locked(&self, state: &mut State, target: AgentId) -> AppResult<Option<RunId>> {
        let Some(b) = state.barriers.get(&target) else {
            return Ok(None);
        };
        let mut inputs: Vec<_> = b.inputs.values().filter_map(|q| q.front()).collect();
        inputs.sort_unstable_by_key(|a| a.route.edge_id.0);
        let mut prompt = format!("## Upstream Inputs ({}/{})", inputs.len(), b.expected.len());
        let mut keys = Vec::with_capacity(inputs.len());
        let mut hop = 0;
        for a in inputs {
            let _ = write!(prompt, "\n\n### From {}\n{}", a.name, a.prompt);
            keys.push((a.route.source_message_id, a.route.edge_id));
            hop = hop.max(a.route.hop);
        }
        let agent = self.get_agent(target).await?;
        let chat = self.get_chat(b.chat).await?;
        let result = self
            .launch_forward(state, agent, chat, prompt, &keys, hop)
            .await;
        // Only consume a round after admission. A failed launch stays retryable.
        if let Some(b) = state.barriers.get_mut(&target) {
            if result.is_ok() {
                for key in &keys {
                    b.keys.remove(key);
                }
                b.inputs.retain(|_, q| {
                    q.pop_front();
                    !q.is_empty()
                });
            }
            if b.inputs.is_empty() {
                self.drop_barrier(state, target);
            } else {
                self.notify_barrier(target, Some(b));
            }
        }
        result
    }

    pub(super) async fn launch_forward(
        &self,
        state: &mut State,
        target: AgentConfig,
        chat: ChatThread,
        prompt: String,
        keys: &[Delivery],
        hop: u8,
    ) -> AppResult<Option<RunId>> {
        let Some((&(source_message_id, source_edge_id), rest)) = keys.split_first() else {
            return Ok(None);
        };
        self.start(
            state,
            target,
            chat,
            crate::runs::UserInput {
                composer: None,
                prompt,
                files: Vec::new(),
                extra_sources: rest.to_vec(),
            },
            MessageOrigin::Forwarded {
                source_message_id,
                source_edge_id,
            },
            hop.saturating_add(1),
        )
        .await
    }
}
