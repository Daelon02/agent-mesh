use super::{now_ms, MeshOrchestrator};
use core_domain::*;
use knowledge::{
    chunk,
    embed::{ApiEmbeddingProvider, EmbeddingProvider, LocalHashEmbedder},
    retrieve,
};
use providers::CancellationToken;
use std::path::Path;

impl MeshOrchestrator {
    pub async fn list_knowledge_bases(&self) -> AppResult<Vec<KnowledgeCollection>> {
        self.repo.list_knowledge_bases().await
    }
    pub async fn knowledge_documents(
        &self,
        id: KnowledgeBaseId,
    ) -> AppResult<Vec<KnowledgeDocument>> {
        self.repo.knowledge_documents(id).await
    }
    pub async fn embedding_profiles(&self) -> AppResult<Vec<ApiServiceConfig>> {
        Ok(self
            .repo
            .list_api_services()
            .await?
            .into_iter()
            .filter(|s| s.vendor != ApiVendor::Anthropic)
            .collect())
    }
    async fn embedder(&self, c: &KnowledgeCollection) -> AppResult<Box<dyn EmbeddingProvider>> {
        c.validate()?;
        match &c.embedding {
            EmbeddingBackend::LocalOffline => Ok(Box::new(LocalHashEmbedder)),
            EmbeddingBackend::ApiService { service_id, model } => {
                let _guard = self.api_versions.lock().await;
                let profile = self.repo.get_api_service(*service_id).await?;
                let provider =
                    ApiEmbeddingProvider::new(profile, model.clone(), self.secrets.clone()).await?;
                provider.check_text(&c.name)?;
                provider.check_text(&c.description)?;
                Ok(Box::new(provider))
            }
        }
    }
    pub async fn save_knowledge_base(&self, c: &KnowledgeCollection) -> AppResult<()> {
        c.validate()?;
        match self.repo.get_knowledge_base(c.id).await {
            Ok(old) if old.embedding != c.embedding => {
                return self.rebuild(&old, c, CancellationToken::new()).await
            }
            Ok(_) | Err(AppError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        self.embedder(c).await?;
        self.repo.save_knowledge_base(c).await
    }
    pub async fn delete_knowledge_base(&self, id: KnowledgeBaseId) -> AppResult<()> {
        self.repo.delete_knowledge_base(id).await
    }
    pub async fn update_kb_position(&self, id: KnowledgeBaseId, x: f32, y: f32) -> AppResult<()> {
        self.repo.update_kb_position(id, x, y).await
    }
    pub async fn ingest_knowledge_file(
        &self,
        id: KnowledgeBaseId,
        path: &Path,
        cancel: CancellationToken,
    ) -> AppResult<bool> {
        let path = path.to_owned();
        let parsed = tokio::task::spawn_blocking(move || {
            let (title, bytes) = chunk::file(&path)?;
            chunk::parse(id, title, bytes, KnowledgeSource::File, now_ms()?)
        })
        .await
        .map_err(|_| AppError::Validation("Cannot read document".into()))??;
        self.index_document(parsed, cancel).await
    }
    pub async fn ingest_chat_message(
        &self,
        id: KnowledgeBaseId,
        message: MessageId,
        cancel: CancellationToken,
    ) -> AppResult<bool> {
        let msg = self.repo.get_message(message).await?;
        let chat = self.repo.get_chat(msg.chat_id).await?;
        let title = format!(
            "{} · {}",
            chat.title.chars().take(100).collect::<String>(),
            &message.to_string()[28..]
        );
        let parsed = chunk::parse(
            id,
            title,
            msg.content.into_bytes(),
            KnowledgeSource::Chat,
            now_ms()?,
        )?;
        self.index_document(parsed, cancel).await
    }
    async fn index_document(
        &self,
        (doc, chunks): (KnowledgeDocument, Vec<KnowledgeChunk>),
        cancel: CancellationToken,
    ) -> AppResult<bool> {
        let c = self.repo.get_knowledge_base(doc.collection_id).await?;
        if self.repo.has_knowledge_document(c.id, &doc.sha256).await? {
            return Ok(false);
        }
        let provider = self.embedder(&c).await?;
        let texts: Vec<_> = chunks.iter().map(|ch| ch.content.clone()).collect();
        let vectors = provider.embed_batch(&texts, cancel.clone()).await?;
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        self.repo
            .insert_knowledge_document(&doc, &c.embedding, &chunks, &provider.model_key(), &vectors)
            .await
    }
    pub async fn delete_knowledge_document(&self, id: KnowledgeDocumentId) -> AppResult<()> {
        self.repo.delete_knowledge_document(id).await
    }
    pub async fn reindex_knowledge_base(
        &self,
        id: KnowledgeBaseId,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        let c = self.repo.get_knowledge_base(id).await?;
        self.rebuild(&c, &c, cancel).await
    }
    async fn rebuild(
        &self,
        old: &KnowledgeCollection,
        new: &KnowledgeCollection,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        // No network calls inside a SQLite transaction. A stale snapshot fails atomically.
        let provider = self.embedder(new).await?;
        let chunks = self.repo.knowledge_chunks(old.id).await?;
        let mut vectors = Vec::new();
        for batch in chunks.chunks(256) {
            let texts: Vec<_> = batch.iter().map(|ch| ch.content.clone()).collect();
            vectors.extend(provider.embed_batch(&texts, cancel.clone()).await?);
        }
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        self.repo
            .replace_knowledge_index(old, new, &chunks, &provider.model_key(), &vectors)
            .await
    }
    pub async fn link_knowledge_agent(&self, link: KnowledgeAgentLink) -> AppResult<()> {
        self.repo.link_kb_agent(link).await
    }
    pub async fn unlink_knowledge_agent(
        &self,
        id: KnowledgeBaseId,
        agent: AgentId,
    ) -> AppResult<()> {
        self.repo.unlink_kb_agent(id, agent).await
    }
    pub async fn search_knowledge(
        &self,
        id: KnowledgeBaseId,
        query: &str,
        k: u8,
        cancel: CancellationToken,
    ) -> AppResult<Vec<KnowledgeHit>> {
        let c = self.repo.get_knowledge_base(id).await?;
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        if query.trim().is_empty() || !self.repo.knowledge_populated(id).await? {
            return Ok(vec![]);
        }
        let provider = self.embedder(&c).await?;
        retrieve::search(self.repo.as_ref(), &c, provider.as_ref(), query, k, cancel).await
    }
    pub(super) async fn knowledge_context(
        &self,
        agent: AgentId,
        prompt: &str,
        cancel: CancellationToken,
    ) -> AppResult<String> {
        if prompt.trim().is_empty() {
            return Ok(String::new());
        }
        let mut hits = Vec::new();
        for link in self.repo.knowledge_links(Some(agent)).await? {
            hits.extend(
                self.search_knowledge(link.collection_id, prompt, link.top_k, cancel.clone())
                    .await?,
            );
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok(retrieve::context(&hits))
    }
}
