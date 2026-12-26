use super::*;
use iced::widget::text_editor;
use uuid::Uuid;

pub struct Editor {
    pub chat: ChatId,
    id: ProjectMemoryId,
    source: Option<MessageId>,
    pub kind: MemoryKind,
    pub title: String,
    pub body: text_editor::Content,
}

#[derive(Clone)]
pub enum Input {
    New(ChatId, Option<MessageId>),
    Title(String),
    Body(text_editor::Action),
    Kind(MemoryKind),
    Save,
    Cancel,
    Delete(ProjectMemoryId),
    Done(ProjectMemoryId, Result<(), String>),
}

impl App {
    pub fn memory_update(&mut self, input: Input) -> Task<Msg> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        match input {
            Input::New(chat, source) => {
                let content = source
                    .and_then(|id| {
                        self.feed
                            .data
                            .history
                            .get(&chat)?
                            .iter()
                            .find(|m| m.id == id)
                    })
                    .map(|m| {
                        m.content
                            .lines()
                            .filter(|line| !contains_credentials(line))
                            .flat_map(str::split_whitespace)
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                self.memory = Some(Editor {
                    chat,
                    id: ProjectMemoryId(Uuid::now_v7()),
                    source,
                    kind: MemoryKind::Decision,
                    title: short_title(&content),
                    body: text_editor::Content::with_text(
                        &content
                            .chars()
                            .take(ProjectMemoryEntry::CONTENT_LIMIT)
                            .collect::<String>(),
                    ),
                });
                self.inspector = Some((chat, view::InspectorTab::Memory));
            }
            Input::Cancel => self.memory = None,
            Input::Done(id, result) => match result {
                Ok(()) => {
                    if self.memory.as_ref().is_some_and(|m| m.id == id) {
                        self.memory = None;
                    }
                    self.notice = None;
                    return self.reload();
                }
                Err(msg) => self.notice = Some((msg, true)),
            },
            Input::Delete(id) => {
                return Task::perform(
                    async move { engine.delete_project_memory(id).await.map_err(error) },
                    move |r| Msg::Memory(Input::Done(id, r)),
                )
            }
            action => {
                let Some(ed) = &mut self.memory else {
                    return Task::none();
                };
                match action {
                    Input::Title(t) => ed.title = t,
                    Input::Kind(k) => ed.kind = k,
                    Input::Body(a) => ed.body.perform(a),
                    Input::Save => {
                        let Some(agent) = self
                            .feed
                            .data
                            .chat(ed.chat)
                            .and_then(|c| self.feed.data.agent(c.agent_id))
                        else {
                            return Task::none();
                        };
                        let id = ed.id;
                        let mut entry = ProjectMemoryEntry {
                            id,
                            workspace_id: agent.workspace_id,
                            kind: ed.kind,
                            title: ed.title.trim().into(),
                            content: ed.body.text().trim().into(),
                            source_message_id: ed.source,
                            created_at: 0,
                            updated_at: 0,
                        };
                        return Task::perform(
                            async move {
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map_err(|_| "Invalid system clock".to_string())?;
                                entry.created_at = now.as_millis().min(i64::MAX as u128) as i64;
                                entry.updated_at = entry.created_at;
                                engine.save_project_memory(&entry).await.map_err(error)
                            },
                            move |r| Msg::Memory(Input::Done(id, r)),
                        );
                    }
                    _ => {}
                }
            }
        }
        Task::none()
    }
}
fn short_title(s: &str) -> String {
    s.chars().take(52).collect()
}
