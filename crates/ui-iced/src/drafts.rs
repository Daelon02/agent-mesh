//! Per-chat persistence of unsent input. Never use the streamed reply as a draft.
use super::*;
use iced::futures::{
    future::{BoxFuture, Shared},
    FutureExt,
};
use iced::widget::text_editor::{Action, Content, Edit};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;

const INTERVAL: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Selected,
    All,
}

#[derive(Default)]
enum Mode {
    #[default]
    Active,
    Closing(iced::window::Id),
    Failed,
}

#[derive(Clone, Copy)]
enum Change {
    Text,
    Files,
}

// Sending or discarding waits for any older save, even if the executor polls the send task first.
#[derive(Clone)]
pub struct Failure {
    pub id: ChatId,
    conflict: bool,
}
type Write = Shared<BoxFuture<'static, Vec<Failure>>>;

#[derive(Default)]
pub(super) struct Autosave {
    pending: HashMap<ChatId, Change>,
    writing: Option<Write>,
    mode: Mode,
    versions: HashMap<ChatId, u64>,
    pub conflicts: HashMap<ChatId, u64>,
}

impl Autosave {
    pub fn revision(&self, id: ChatId) -> u64 {
        self.versions.get(&id).copied().unwrap_or_default()
    }
    pub fn text(&mut self, id: ChatId) {
        self.pending.entry(id).or_insert(Change::Text);
        self.retry();
    }

    pub fn files(&mut self, id: ChatId) {
        self.pending.insert(id, Change::Files);
        self.retry();
    }

    pub fn retry(&mut self) {
        if matches!(self.mode, Mode::Failed) {
            self.mode = Mode::Active;
        }
    }

    pub fn before_commit(&self) -> Option<Write> {
        self.writing.clone()
    }

    pub fn close(&mut self, id: iced::window::Id) {
        self.mode = Mode::Closing(id);
    }

    pub fn subscription(&self) -> Subscription<Msg> {
        if self
            .pending
            .keys()
            .any(|id| !self.conflicts.contains_key(id))
            && self.writing.is_none()
            && matches!(self.mode, Mode::Active)
        {
            iced::time::every(INTERVAL).map(|_| Msg::SaveDrafts)
        } else {
            Subscription::none()
        }
    }
}

const PREVIEW_CHARS: usize = 56;

fn excerpt(line: &str) -> Option<String> {
    let mut result = String::new();
    let mut space = false;
    for ch in line
        .trim_start()
        .graphemes(true)
        .take(PREVIEW_CHARS + 1)
        .flat_map(str::chars)
    {
        if ch.is_whitespace() || ch.is_control() {
            space = true;
        } else {
            if space && !result.is_empty() {
                result.push(' ');
            }
            space = false;
            result.push(ch);
        }
    }
    (!result.is_empty()).then(|| shorten(&result, PREVIEW_CHARS))
}

pub(super) fn shorten(value: &str, limit: usize) -> String {
    match value.grapheme_indices(true).nth(limit) {
        Some((offset, _)) => format!("{}…", value[..offset].trim_end()),
        None => value.to_owned(),
    }
}

impl App {
    /// The editor wins even when empty: an older SQLite snapshot must never
    /// resurrect a cleared or just-sent draft while the next save is pending.
    pub(super) fn draft_preview(&self, id: ChatId) -> Option<String> {
        if let Some(editor) = self.feed.editors.get(&id) {
            return editor
                .lines()
                .find_map(|line| excerpt(&line.text))
                .or_else(|| {
                    let first = self.attachments.drafts.get(&id)?.files.first()?;
                    excerpt(&first.preview.name)
                });
        }
        self.feed
            .data
            .draft_previews
            .get(&id)?
            .lines()
            .find_map(excerpt)
    }

    pub(super) fn sidebar_drafts(&self) -> HashMap<ChatId, String> {
        let persisted = self
            .feed
            .data
            .draft_previews
            .keys()
            .filter(|id| !self.feed.editors.contains_key(id));
        persisted
            .chain(self.feed.editors.keys())
            .filter_map(|&id| self.draft_preview(id).map(|preview| (id, preview)))
            .collect()
    }

    /// Freeze the scope before asking for confirmation. Search and pinning
    /// affect presentation only, never the set passed to storage.
    pub(super) fn review_drafts(&self, scope: Scope) -> Option<Dialog> {
        let ids: Vec<_> = self
            .feed
            .data
            .chats
            .iter()
            .map(|c| c.id)
            .filter(|id| scope == Scope::All || self.nav.checked_drafts.contains(id))
            .filter(|id| self.draft_preview(*id).is_some())
            .collect();
        (!ids.is_empty()).then(|| Dialog::DiscardDrafts(scope, ids.into()))
    }

    // Both send and discard commit to SQLite first. Leave any text typed
    // during a send in the editor, and do not create editors for hidden chats.
    pub(super) fn clear_draft(&mut self, id: ChatId, sent: Option<&str>) {
        self.nav.checked_drafts.remove(&id);
        self.autosave.pending.remove(&id);
        self.autosave.conflicts.remove(&id);
        *self.autosave.versions.entry(id).or_default() += 1;
        self.feed.data.draft_previews.remove(&id);
        self.attachments.drafts.remove(&id);
        if let Some(editor) = self.feed.editors.get_mut(&id) {
            if sent.is_some_and(|old| composer::prompt(editor) != old) {
                self.autosave.text(id);
            } else {
                *editor = Default::default();
            }
        }
    }

    pub(super) fn restore_drafts(&mut self, data: &mut Data) {
        self.autosave
            .pending
            .retain(|id, _| data.chat(*id).is_some());
        self.autosave
            .versions
            .retain(|id, _| data.chat(*id).is_some());
        self.autosave
            .conflicts
            .retain(|id, _| data.chat(*id).is_some());
        for (&id, version) in &data.versions {
            if data.chat(id).is_none() || self.busy_composers.contains(&id) {
                continue;
            }
            if self.autosave.revision(id) < version.revision {
                if self.autosave.pending.contains_key(&id)
                    || self
                        .attachments
                        .drafts
                        .get(&id)
                        .is_some_and(|d| d.loading > 0)
                {
                    self.autosave.conflicts.insert(id, version.revision);
                } else {
                    self.autosave.versions.insert(id, version.revision);
                    self.feed.editors.remove(&id);
                    self.attachments.drafts.remove(&id);
                }
            }
        }
        for (id, draft) in data.restored.drain() {
            if self.feed.editors.contains_key(&id)
                || self.autosave.revision(id)
                    > data.versions.get(&id).copied().unwrap_or_default().revision
            {
                continue;
            }
            let mut editor = Content::new();
            if !draft.text.is_empty() {
                editor.perform(Action::Edit(Edit::Paste(Arc::new(draft.text))));
            }
            self.feed.editors.insert(id, editor);
            if !draft.files.is_empty() {
                let cards = draft
                    .files
                    .iter()
                    .map(|f| attachments::Card::from(&f.preview))
                    .collect();
                self.attachments.drafts.insert(
                    id,
                    attachments::Draft {
                        files: draft.files,
                        cards,
                        loading: 0,
                    },
                );
            }
        }
    }

    pub(super) fn resolve_draft(&mut self, id: ChatId, local: bool) -> Task<Msg> {
        if self.busy_composers.contains(&id)
            || self
                .attachments
                .drafts
                .get(&id)
                .is_some_and(|d| d.loading > 0)
        {
            return Task::none();
        }
        let Some(rev) = self.autosave.conflicts.remove(&id) else {
            return Task::none();
        };
        self.notice = None;
        self.autosave.versions.insert(id, rev);
        self.autosave.retry();
        if local {
            self.autosave.files(id);
            self.save_drafts()
        } else {
            self.autosave.pending.remove(&id);
            self.feed.editors.remove(&id);
            self.attachments.drafts.remove(&id);
            self.reload()
        }
    }

    pub(super) fn save_drafts(&mut self) -> Task<Msg> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.autosave.writing.is_some() {
            return Task::none();
        }
        let mut batch = Vec::new();
        self.autosave.pending.retain(|id, change| {
            if self.busy_composers.contains(id) || self.autosave.conflicts.contains_key(id) {
                return true;
            }
            if let Some(editor) = self.feed.editors.get(id) {
                let files = match change {
                    Change::Text => None,
                    Change::Files => Some(
                        self.attachments
                            .drafts
                            .get(id)
                            .map(|d| d.files.clone())
                            .unwrap_or_default(),
                    ),
                };
                // Reserve the next version before the corresponding event can arrive.
                let revision = self.autosave.versions.entry(*id).or_default();
                batch.push((*id, *revision, composer::prompt(editor), files));
                *revision += 1;
            }
            false
        });
        if batch.is_empty() {
            return Task::none();
        }
        let save = async move {
            let mut failed = Vec::new();
            for (id, rev, text, files) in batch {
                if let Err(err) = engine
                    .update_draft(orchestrator::DraftKey::at(id, rev), &text, files.as_deref())
                    .await
                {
                    failed.push(Failure {
                        id,
                        conflict: matches!(err, AppError::DraftConflict),
                    });
                }
            }
            failed
        }
        .boxed()
        .shared();
        self.autosave.writing = Some(save.clone());
        Task::perform(save, Msg::DraftsSaved)
    }

    pub(super) fn drafts_saved(&mut self, failed: Vec<Failure>) -> Task<Msg> {
        self.autosave.writing = None;
        if failed.is_empty() {
            return Task::none();
        }
        let conflict = failed.iter().any(|f| f.conflict);
        for issue in failed {
            let id = issue.id;
            if self.feed.editors.contains_key(&id) {
                let version = self.autosave.versions.entry(id).or_default();
                *version = version.saturating_sub(1);
                if issue.conflict {
                    self.autosave.conflicts.insert(id, *version + 1);
                }
                self.autosave.files(id);
            }
        }
        if conflict {
            self.notice = Some(("Draft changed on another device.".into(), true));
            return self.reload();
        }
        self.autosave.mode = Mode::Failed;
        self.notice = Some((
            "Could not save a draft. Check disk space and retry before closing.".into(),
            true,
        ));
        Task::none()
    }

    pub(super) fn finish_close(&mut self, task: Task<Msg>) -> Task<Msg> {
        let Mode::Closing(id) = self.autosave.mode else {
            return task;
        };
        if self.autosave.writing.is_some()
            || self.settings.writing()
            || self.remote.busy
            || !self.busy_composers.is_empty()
            || self.attachments.drafts.values().any(|d| d.loading > 0)
        {
            return task;
        }
        if !self.autosave.conflicts.is_empty() {
            self.autosave.mode = Mode::Active;
            self.notice = Some(("Draft changed on another device.".into(), true));
            return task;
        }
        if self.autosave.pending.is_empty() {
            if let Some(server) = self.remote.handle.take() {
                self.remote.busy = true;
                return Task::perform(async move { server.stop().await }, |_| {
                    Msg::Remote(remote::Input::Closed)
                });
            }
            iced::window::close(id)
        } else {
            Task::batch([task, self.save_drafts()])
        }
    }
}
