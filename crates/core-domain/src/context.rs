use crate::{looks_secret, AppError, AppResult, ChatId, MessageId, RunId, ToolCallId};
use serde::{Deserialize, Serialize};

/// Approximate BPE cost in UTF-8 bytes. No tokenizer downloads on the input path.
pub fn estimated_tokens(text: &str) -> u32 {
    text.len().div_ceil(4).min(u32::MAX as usize) as u32
}

#[derive(Clone, PartialEq, Eq)]
pub struct ChatSummary {
    pub chat_id: ChatId,
    pub through_message_id: MessageId,
    pub summary_text: String,
    pub token_estimate: u32,
    pub updated_at: i64,
}

pub fn contains_credentials(s: &str) -> bool {
    let compact: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
        .collect();
    looks_secret(s)
        || looks_secret(&compact)
        || s.to_ascii_lowercase()
            .contains("-----begin rsa private key")
        || s.contains("ya29.")
}

impl ChatSummary {
    pub fn validate(&self) -> AppResult<()> {
        let s = &self.summary_text;
        if s.trim().is_empty() || s.len() > 64 * 1024 || s.contains('\0') || contains_credentials(s)
        {
            return Err(AppError::Validation(
                "Invalid summary or inline credentials".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextBreakdown {
    pub system_tokens: u32,
    pub memory_tokens: u32,
    pub skills_tokens: u32,
    pub mcp_tokens: u32,
    pub summary_tokens: u32,
    pub history_tokens: u32,
    pub rag_tokens: u32,
    pub prompt_tokens: u32,
}
impl ContextBreakdown {
    pub fn total(&self) -> u32 {
        [
            self.system_tokens,
            self.memory_tokens,
            self.skills_tokens,
            self.mcp_tokens,
            self.summary_tokens,
            self.history_tokens,
            self.rag_tokens,
            self.prompt_tokens,
        ]
        .into_iter()
        .fold(0, u32::saturating_add)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompactionSettings {
    pub auto_compact_threshold: Option<u32>,
    pub keep_recent_turns: u8,
}
impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            auto_compact_threshold: Some(20_000),
            keep_recent_turns: 6,
        }
    }
}

#[derive(Clone)]
pub struct ToolArtifact {
    pub chat_id: ChatId,
    pub run_id: RunId,
    pub call_id: ToolCallId,
    pub label: String,
}
