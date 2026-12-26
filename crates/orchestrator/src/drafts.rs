//! All editors on this desktop share one engine. Revision counters last for
//! the lifetime of that engine. SQLite owns the actual drafts.
//! Lock order: run admission first, then drafts. Never acquire admission here.
use super::*;
use core_domain::{Attachment, ChatDraft, ChatMessage};
use storage::AttachmentRecord;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DraftVersion {
    pub revision: u64,
    pub files: u64,
}

#[derive(Clone, Copy)]
pub struct DraftKey {
    pub(super) chat: ChatId,
    expected: Option<u64>,
}
impl From<ChatId> for DraftKey {
    fn from(chat: ChatId) -> Self {
        Self {
            chat,
            expected: None,
        }
    }
}
impl DraftKey {
    pub fn at(chat: ChatId, revision: u64) -> Self {
        Self {
            chat,
            expected: Some(revision),
        }
    }
    fn check(self, versions: &HashMap<ChatId, DraftVersion>) -> AppResult<()> {
        let revision = versions
            .get(&self.chat)
            .copied()
            .unwrap_or_default()
            .revision;
        if self.expected.is_some_and(|v| v != revision) {
            return Err(AppError::DraftConflict);
        }
        Ok(())
    }
}

impl MeshOrchestrator {
    fn publish_draft(
        &self,
        versions: &mut HashMap<ChatId, DraftVersion>,
        chat_id: ChatId,
        files: bool,
    ) -> DraftVersion {
        let version = versions.entry(chat_id).or_default();
        version.revision += 1;
        if files {
            version.files = version.revision;
        }
        self.emit(OrchestratorEvent::DraftChanged {
            chat_id,
            revision: version.revision,
        });
        *version
    }

    pub async fn draft_directory(
        &self,
    ) -> AppResult<(HashMap<ChatId, String>, HashMap<ChatId, DraftVersion>)> {
        let versions = self.drafts.lock().await;
        let previews = self.repo.draft_previews().await?.into_iter().collect();
        Ok((previews, versions.clone()))
    }

    pub async fn draft_snapshot(&self, id: ChatId) -> AppResult<(DraftVersion, ChatDraft)> {
        let versions = self.drafts.lock().await;
        self.repo.get_chat(id).await?;
        let version = versions.get(&id).copied().unwrap_or_default();
        Ok((version, self.repo.load_draft(id).await?))
    }

    /// None keeps all attachment bodies. Some(&[]) explicitly removes them.
    pub async fn update_draft(
        &self,
        key: DraftKey,
        text: &str,
        files: Option<&[Attachment]>,
    ) -> AppResult<DraftVersion> {
        let mut versions = self.drafts.lock().await;
        key.check(&versions)?;
        if key.expected.is_some() {
            self.repo.get_chat(key.chat).await?;
        }
        self.repo.save_draft(key.chat, text, files).await?;
        Ok(self.publish_draft(&mut versions, key.chat, files.is_some()))
    }

    pub async fn discard_drafts(&self, chats: &[ChatId]) -> AppResult<()> {
        let keys = chats
            .iter()
            .copied()
            .map(DraftKey::from)
            .collect::<Vec<_>>();
        self.discard_checked(&keys).await
    }

    pub async fn discard_checked(&self, keys: &[DraftKey]) -> AppResult<()> {
        let mut versions = self.drafts.lock().await;
        for key in keys {
            key.check(&versions)?;
        }
        let ids = keys.iter().map(|k| k.chat).collect::<Vec<_>>();
        self.repo.discard_drafts(&ids).await?;
        for id in ids {
            self.publish_draft(&mut versions, id, true);
        }
        Ok(())
    }

    pub(super) async fn commit_composer(
        &self,
        message: &ChatMessage,
        records: &[AttachmentRecord<'_>],
        composer: Option<DraftKey>,
        extra: &[crate::Delivery],
    ) -> AppResult<bool> {
        let Some(key) = composer else {
            return self
                .repo
                .commit_with_sources(extra, message, records, None, None)
                .await;
        };
        let mut versions = self.drafts.lock().await;
        key.check(&versions)?;
        let inserted = self
            .repo
            .commit_input(message, records, Some(key.chat))
            .await?;
        if inserted {
            self.publish_draft(&mut versions, key.chat, true);
        }
        Ok(inserted)
    }
}
