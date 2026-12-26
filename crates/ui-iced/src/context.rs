use super::*;
use iced::widget::text_editor;
use providers::CancellationToken;

#[derive(Default)]
pub struct State {
    pub expanded: HashSet<ChatId>,
    pub editors: HashMap<ChatId, text_editor::Content>,
    pub pending: HashMap<ChatId, CancellationToken>,
    revisions: HashMap<ChatId, uuid::Uuid>,
}

impl State {
    pub fn retain(&mut self, data: &Data) {
        self.revisions
            .retain(|chat, _| data.history.contains_key(chat));
        self.expanded.retain(|id| data.chat(*id).is_some());
        self.editors.retain(|id, _| data.chat(*id).is_some());
    }
}

#[derive(Clone)]
pub enum Input {
    Estimate(ChatId, uuid::Uuid),
    Estimated(ChatId, uuid::Uuid, u32),
    Toggle(ChatId),
    Edit(ChatId),
    Text(ChatId, text_editor::Action),
    Discard(ChatId),
    Compact(ChatId),
    Cancel(ChatId),
    Save(ChatId),
    Clear(ChatId),
    Done(ChatId, Result<(), String>),
}

impl App {
    pub fn schedule_rag(&mut self, id: ChatId) -> Task<Msg> {
        let rev = uuid::Uuid::now_v7();
        self.context.revisions.insert(id, rev);
        Task::perform(
            async { tokio::time::sleep(std::time::Duration::from_millis(350)).await },
            move |_| Msg::Context(Input::Estimate(id, rev)),
        )
    }

    pub fn context_update(&mut self, input: Input) -> Task<Msg> {
        let Some(e) = self.engine.clone() else {
            return Task::none();
        };
        let state = &mut self.context;
        match input {
            Input::Estimate(id, rev) => {
                if state.revisions.get(&id) != Some(&rev) {
                    return Task::none();
                }
                let Some(chat) = self.feed.data.chat(id) else {
                    return Task::none();
                };
                let Some(editor) = self.feed.editors.get(&id) else {
                    return Task::none();
                };
                let agent = chat.agent_id;
                let draft = composer::prompt(editor);
                return Task::perform(
                    async move { e.estimate_rag(agent, &draft).await.unwrap_or_default() },
                    move |tokens| Msg::Context(Input::Estimated(id, rev, tokens)),
                );
            }
            Input::Estimated(id, rev, tokens) => {
                if state.revisions.get(&id) == Some(&rev) {
                    if let Some(b) = self.feed.data.budgets.get_mut(&id) {
                        b.rag_tokens = tokens;
                    }
                }
            }
            Input::Toggle(id) => {
                if !state.expanded.remove(&id) {
                    state.expanded.insert(id);
                }
            }
            Input::Edit(id) => {
                if let Some(s) = self.feed.data.summaries.get(&id) {
                    state
                        .editors
                        .insert(id, text_editor::Content::with_text(&s.summary_text));
                }
            }
            Input::Text(id, action) => {
                if let Some(ed) = state.editors.get_mut(&id) {
                    ed.perform(action);
                }
            }
            Input::Discard(id) => {
                state.editors.remove(&id);
            }
            Input::Cancel(id) => {
                if let Some(c) = state.pending.get(&id) {
                    c.cancel();
                }
            }
            Input::Compact(id) | Input::Save(id) | Input::Clear(id) => {
                if state.pending.contains_key(&id) || self.feed.data.active(id) {
                    return Task::none();
                }
                let text = state.editors.get(&id).map(composer::prompt);
                let cancel = CancellationToken::new();
                state.pending.insert(id, cancel.clone());
                return Task::perform(
                    async move {
                        let result = match input {
                            Input::Save(_) => e
                                .save_chat_summary(id, text.as_deref().unwrap_or_default())
                                .await
                                .map(|_| ()),
                            Input::Clear(_) => e.clear_chat_summary(id).await,
                            _ => e.compact_chat(id, cancel).await.map(|_| ()),
                        };
                        result.map_err(|err| match err {
                            AppError::Validation(msg) => msg,
                            AppError::Cancelled => "Compaction cancelled".into(),
                            _ => "Could not update chat summary".into(),
                        })
                    },
                    move |r| Msg::Context(Input::Done(id, r)),
                );
            }
            Input::Done(id, result) => {
                state.pending.remove(&id);
                match result {
                    Ok(()) => {
                        state.editors.remove(&id);
                        state.expanded.insert(id);
                        self.notice = None;
                    }
                    Err(message) => self.notice = Some((message, true)),
                }
            }
        }
        Task::none()
    }
}
