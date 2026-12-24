//! Local-only previews. No database changes or network requests during discovery.
mod antigravity;
mod exports;

use core_domain::{AgentId, AppError, AppResult, ChatId, MessageRole, ProviderKind};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf};

const MAX_TEXT: usize = 128 * 1024 * 1024;
const MAX_CHATS: usize = 100_000;
const MAX_MESSAGES: usize = 500_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    ChatGpt,
    Claude,
    Antigravity,
}
impl Source {
    pub fn for_agent(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::ChatGpt => Self::ChatGpt,
            ProviderKind::ClaudeDesktop => Self::Claude,
            ProviderKind::Antigravity | ProviderKind::Gemini => Self::Antigravity,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
        }
    }
}

pub struct Entry {
    pub role: MessageRole,
    pub text: String,
    pub timestamp: Option<i64>,
}
impl Entry {
    fn new(role: MessageRole, text: String, timestamp: Option<i64>) -> Option<Self> {
        if text.trim().is_empty() || text.contains('\0') {
            return None;
        }
        Some(Self {
            role,
            text,
            timestamp: timestamp.filter(|ms| *ms > 0),
        })
    }
}

pub struct Conversation {
    pub title: String,
    pub entries: Vec<Entry>,
    pub folder_hint: Option<String>,
    pub origin: &'static str,
    key: [u8; 32],
}
impl Conversation {
    pub(crate) fn agent_key(&self, agent: AgentId) -> [u8; 32] {
        Sha256::new()
            .chain_update(agent.0.as_bytes())
            .chain_update(self.key)
            .finalize()
            .into()
    }
    pub fn date(&self) -> Option<String> {
        let ms = self.entries.last()?.timestamp?;
        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
            .ok()
            .map(|t| t.date().to_string())
    }
}

pub struct Archive {
    pub source: Source,
    pub chats: Vec<Conversation>,
    pub skipped: usize,
    keys: HashSet<[u8; 32]>,
    bytes: usize,
    messages: usize,
}

pub struct ImportResult {
    pub opened: ChatId,
    pub created: Vec<ChatId>,
    pub existing: usize,
}

fn invalid(reason: &str) -> AppError {
    AppError::Validation(reason.into())
}

impl Archive {
    fn new(source: Source) -> Self {
        Self {
            source,
            chats: Vec::new(),
            skipped: 0,
            keys: HashSet::new(),
            bytes: 0,
            messages: 0,
        }
    }

    fn push(
        &mut self,
        id: &str,
        name: &str,
        origin: &'static str,
        folder: Option<&str>,
        entries: Vec<Entry>,
    ) -> AppResult<()> {
        let Some(first) = entries.first() else {
            self.skipped += 1;
            return Ok(());
        };
        let mut hash = Sha256::new()
            .chain_update(self.source.label())
            .chain_update([0]);
        if id.trim().is_empty() {
            hash.update(name);
            for msg in &entries {
                hash.update([msg.role as u8]);
                hash.update(msg.text.len().to_le_bytes());
                hash.update(&msg.text);
            }
        } else {
            hash.update(id);
        }
        let key = hash.finalize().into();
        if !self.keys.insert(key) {
            self.skipped += 1;
            return Ok(());
        }
        let name = if name.trim().is_empty() {
            first.text.as_str()
        } else {
            name
        };
        let title = name
            .trim()
            .chars()
            .take(150)
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect::<String>();
        self.bytes += entries.iter().map(|m| m.text.len()).sum::<usize>();
        self.messages += entries.len();
        if self.bytes > MAX_TEXT || self.messages > MAX_MESSAGES || self.chats.len() >= MAX_CHATS {
            return Err(invalid("Too much history. Choose fewer files."));
        }
        self.chats.push(Conversation {
            title,
            entries,
            folder_hint: folder.and_then(folder_name),
            origin,
            key,
        });
        Ok(())
    }

    fn finish(mut self) -> AppResult<Self> {
        if self.chats.is_empty() {
            return Err(invalid(match self.source {
                Source::ChatGpt=>"No ChatGPT text chats found. Choose a ChatGPT export ZIP or conversations JSON.",
                Source::Claude=>"No Claude text chats found. Choose a Claude export ZIP or conversations JSON.",
                Source::Antigravity=>"No readable Antigravity chats. Close active sessions and try again, or choose conversation .db files.",
            }));
        }
        self.chats
            .sort_by_key(|chat| std::cmp::Reverse(chat.entries.last().and_then(|m| m.timestamp)));
        Ok(self)
    }

    pub async fn from_files(source: Source, paths: Vec<PathBuf>) -> AppResult<Self> {
        if source == Source::Antigravity {
            return antigravity::read(paths.into_iter().map(|p| (p, "Antigravity")).collect())
                .await;
        }
        tokio::task::spawn_blocking(move || exports::read(source, paths))
            .await
            .map_err(|_| invalid("Could not read the export."))?
    }

    pub async fn local_antigravity() -> AppResult<Self> {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .filter(|p| !p.is_empty())
            .ok_or_else(|| invalid("Choose the Antigravity conversation databases manually."))?;
        antigravity::scan(PathBuf::from(home).join(".gemini")).await
    }
}

// Persist only a display name, never a source machine's absolute path.
fn folder_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let path = if raw.starts_with("file:") {
        url::Url::parse(raw)
            .ok()?
            .to_file_path()
            .ok()?
            .to_string_lossy()
            .into_owned()
    } else if raw.contains("://") {
        return None;
    } else {
        raw.to_owned()
    };
    let leaf = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?
        .trim();
    if leaf.is_empty()
        || matches!(leaf, "." | "..")
        || leaf.contains(char::is_control)
        || leaf.ends_with(':')
        || uuid::Uuid::try_parse(leaf).is_ok()
    {
        return None;
    }
    Some(leaf.chars().take(100).collect())
}
