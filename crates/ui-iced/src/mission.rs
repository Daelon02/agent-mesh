use super::*;
use orchestrator::GraphSnapshot;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Approvals,
    Running,
    Unread,
}

impl Filter {
    pub fn includes(self, kind: Self) -> bool {
        self == Self::All || self == kind
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Connections,
    Knowledge,
    Activity,
}

pub enum Outcome {
    Completed(String),
    Failed(String),
}

#[derive(Default)]
pub struct Mission {
    pub filter: Filter,
    pub panel: Panel,
    pub unread: HashMap<ChatId, (RunId, Outcome)>,
    // The commit and terminal event refer to the same result. Opening it
    // between the two must not produce a second unread notification.
    committed: HashSet<RunId>,
}

impl Mission {
    pub fn count(&self, graph: &GraphSnapshot, filter: Filter) -> usize {
        match filter {
            Filter::Approvals => graph.pending_approvals.len() + graph.verification_approvals.len(),
            Filter::Running => graph.runs.len() + graph.fan_in_waiting.len(),
            Filter::Unread => self.unread.len(),
            Filter::All => {
                graph.pending_approvals.len()
                    + graph.verification_approvals.len()
                    + graph.fan_in_waiting.len()
                    + graph.runs.len()
                    + self.unread.len()
            }
        }
    }

    pub fn observe(&mut self, event: Option<&Event>) {
        match event {
            Some(Event::MessageCommitted { run_id, message })
                if message.role == MessageRole::Assistant =>
            {
                self.committed.insert(*run_id);
                let excerpt = message.content.chars().take(160).collect();
                self.unread
                    .insert(message.chat_id, (*run_id, Outcome::Completed(excerpt)));
            }
            Some(Event::RunStateChanged {
                chat_id,
                run_id,
                state,
                ..
            }) => {
                let outcome = match state {
                    RunState::Completed if !self.committed.remove(run_id) => {
                        Outcome::Completed(String::new())
                    }
                    RunState::Failed { message } => {
                        self.committed.remove(run_id);
                        Outcome::Failed(message.to_owned())
                    }
                    _ => return,
                };
                self.unread.insert(*chat_id, (*run_id, outcome));
            }
            None => self.committed.clear(),
            _ => {}
        }
    }

    pub fn mark_visible(&mut self, tab: Tab, selection: Selection) {
        if tab == Tab::Chats && !self.unread.is_empty() {
            for chat in [selection.chat, selection.split].into_iter().flatten() {
                self.unread.remove(&chat);
            }
        }
    }
}
