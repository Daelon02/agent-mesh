use crate::{
    looks_secret, AgentId, ApiServiceId, AppError, AppResult, KnowledgeBaseId, KnowledgeChunkId,
    KnowledgeDocumentId, ModelId, WorkspaceId,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub enum EmbeddingBackend {
    #[default]
    LocalOffline,
    ApiService {
        service_id: ApiServiceId,
        model: ModelId,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeCollection {
    pub id: KnowledgeBaseId,
    pub workspace_id: Option<WorkspaceId>,
    pub name: String,
    pub description: String,
    pub embedding: EmbeddingBackend,
    pub canvas_x: f32,
    pub canvas_y: f32,
    pub created_at: i64,
}

pub fn validate_embedding_model(name: &str) -> AppResult<()> {
    if name.len() > 160
        || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        || looks_secret(name)
        || name.starts_with("sk-")
    {
        return Err(AppError::Validation("Invalid embedding model".into()));
    }
    Ok(())
}
impl KnowledgeCollection {
    pub fn validate(&self) -> AppResult<()> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 120
            || self.description.chars().count() > 1024
            || [&self.name, &self.description].iter().any(|s| {
                s.contains(char::is_control)
                    || looks_secret(s)
                    || s.split_whitespace().any(|w| w.starts_with("sk-"))
            })
            || !self.canvas_x.is_finite()
            || !self.canvas_y.is_finite()
        {
            return Err(AppError::Validation("Invalid knowledge collection".into()));
        }
        if let EmbeddingBackend::ApiService { model, .. } = &self.embedding {
            validate_embedding_model(&model.0)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KnowledgeSource {
    File,
    Chat,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeDocument {
    pub id: KnowledgeDocumentId,
    pub collection_id: KnowledgeBaseId,
    pub title: String,
    pub sha256: String,
    pub source_kind: KnowledgeSource,
    pub chunk_count: u32,
    pub byte_len: u64,
    pub created_at: i64,
}
#[derive(Debug, Clone)]
pub struct KnowledgeChunk {
    pub id: KnowledgeChunkId,
    pub content: String,
}
#[derive(Debug, Clone)]
pub struct KnowledgeHit {
    pub collection_id: KnowledgeBaseId,
    pub collection_name: String,
    pub document_id: KnowledgeDocumentId,
    pub document_title: String,
    pub chunk_index: u32,
    pub content: String,
    pub score: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnowledgeAgentLink {
    pub collection_id: KnowledgeBaseId,
    pub agent_id: AgentId,
    pub top_k: u8,
}
