use super::{changed, codec, db, encode, SqliteRepository};
use async_trait::async_trait;
use core_domain::*;
use sqlx::{sqlite::SqliteRow, Row, SqliteConnection};
use std::collections::HashMap;
use uuid::Uuid;

fn invalid() -> AppError {
    AppError::Storage("Invalid knowledge record".into())
}
fn stale() -> AppError {
    AppError::Validation("Knowledge collection changed. Retry the operation.".into())
}

fn collection(r: &SqliteRow) -> AppResult<KnowledgeCollection> {
    let c = KnowledgeCollection {
        id: KnowledgeBaseId(codec::id(r, "id").map_err(db)?),
        workspace_id: r
            .try_get::<Option<String>, _>("workspace_id")
            .map_err(db)?
            .map(|s| Uuid::try_parse(&s).map(WorkspaceId).map_err(|_| invalid()))
            .transpose()?,
        name: r.try_get("name").map_err(db)?,
        description: r.try_get("description").map_err(db)?,
        embedding: serde_json::from_str(r.try_get("embedding").map_err(db)?)
            .map_err(|_| invalid())?,
        canvas_x: r.try_get("canvas_x").map_err(db)?,
        canvas_y: r.try_get("canvas_y").map_err(db)?,
        created_at: r.try_get("created_at").map_err(db)?,
    };
    c.validate()?;
    Ok(c)
}

async fn write_base(
    conn: &mut SqliteConnection,
    c: &KnowledgeCollection,
    allow_change: bool,
) -> AppResult<()> {
    c.validate()?;
    let write=sqlx::query("INSERT INTO kb_collections(id,workspace_id,name,description,embedding,canvas_x,canvas_y,created_at)
        VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET workspace_id=excluded.workspace_id,name=excluded.name,
        description=excluded.description,embedding=excluded.embedding,canvas_x=excluded.canvas_x,canvas_y=excluded.canvas_y
        WHERE ? OR embedding=excluded.embedding OR NOT EXISTS(SELECT 1 FROM kb_documents WHERE collection_id=excluded.id)")
        .bind(c.id.to_string()).bind(c.workspace_id.map(|w|w.to_string())).bind(&c.name).bind(&c.description)
        .bind(encode(&c.embedding)?).bind(c.canvas_x).bind(c.canvas_y).bind(c.created_at).bind(allow_change)
        .execute(conn).await.map_err(db)?;
    if write.rows_affected() == 0 {
        return Err(stale());
    }
    Ok(())
}

async fn put_vectors(
    conn: &mut SqliteConnection,
    chunks: &[KnowledgeChunk],
    key: &str,
    vectors: &[Vec<f32>],
) -> AppResult<()> {
    if vectors.len() != chunks.len() || key.is_empty() || looks_secret(key) {
        return Err(invalid());
    }
    for (chunk, v) in chunks.iter().zip(vectors) {
        let norm = v.iter().map(|x| x * x).sum::<f32>();
        if v.len() > 16384
            || v.len() != vectors[0].len()
            || !norm.is_finite()
            || (norm - 1.).abs() > 0.001
        {
            return Err(invalid());
        }
        let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        sqlx::query("INSERT INTO kb_embeddings(chunk_id,model_key,dim,vector) VALUES(?,?,?,?)
            ON CONFLICT(chunk_id) DO UPDATE SET model_key=excluded.model_key,dim=excluded.dim,vector=excluded.vector")
            .bind(chunk.id.to_string()).bind(key).bind(v.len() as i64).bind(bytes).execute(&mut *conn).await.map_err(db)?;
    }
    Ok(())
}

fn fts_query(s: &str) -> String {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .take(48)
        .map(|s| format!("\"{}\"", s.chars().take(96).collect::<String>()))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub struct VectorRow {
    pub seq: i64,
    pub id: KnowledgeChunkId,
    pub vector: Vec<f32>,
}

#[async_trait]
pub trait KnowledgeRepository: Send + Sync {
    async fn list_knowledge_bases(&self) -> AppResult<Vec<KnowledgeCollection>>;
    async fn get_knowledge_base(&self, id: KnowledgeBaseId) -> AppResult<KnowledgeCollection>;
    async fn save_knowledge_base(&self, c: &KnowledgeCollection) -> AppResult<()>;
    async fn delete_knowledge_base(&self, id: KnowledgeBaseId) -> AppResult<()>;
    async fn update_kb_position(&self, id: KnowledgeBaseId, x: f32, y: f32) -> AppResult<()>;
    async fn knowledge_counts(&self) -> AppResult<HashMap<KnowledgeBaseId, u32>>;
    async fn knowledge_documents(&self, id: KnowledgeBaseId) -> AppResult<Vec<KnowledgeDocument>>;
    async fn knowledge_populated(&self, id: KnowledgeBaseId) -> AppResult<bool>;
    async fn has_knowledge_document(&self, id: KnowledgeBaseId, sha: &str) -> AppResult<bool>;
    async fn insert_knowledge_document(
        &self,
        d: &KnowledgeDocument,
        backend: &EmbeddingBackend,
        chunks: &[KnowledgeChunk],
        key: &str,
        vectors: &[Vec<f32>],
    ) -> AppResult<bool>;
    async fn delete_knowledge_document(&self, id: KnowledgeDocumentId) -> AppResult<()>;
    async fn knowledge_chunks(&self, id: KnowledgeBaseId) -> AppResult<Vec<KnowledgeChunk>>;
    async fn replace_knowledge_index(
        &self,
        prior: &KnowledgeCollection,
        c: &KnowledgeCollection,
        chunks: &[KnowledgeChunk],
        key: &str,
        vectors: &[Vec<f32>],
    ) -> AppResult<()>;
    async fn link_kb_agent(&self, link: KnowledgeAgentLink) -> AppResult<()>;
    async fn unlink_kb_agent(&self, id: KnowledgeBaseId, agent: AgentId) -> AppResult<()>;
    async fn knowledge_links(&self, agent: Option<AgentId>) -> AppResult<Vec<KnowledgeAgentLink>>;
    async fn knowledge_fts(
        &self,
        id: KnowledgeBaseId,
        q: &str,
        limit: u32,
    ) -> AppResult<Vec<KnowledgeChunkId>>;
    async fn knowledge_vectors(
        &self,
        id: KnowledgeBaseId,
        key: &str,
        dim: u32,
        after: i64,
    ) -> AppResult<Vec<VectorRow>>;
    async fn knowledge_hits(
        &self,
        id: KnowledgeBaseId,
        ids: &[KnowledgeChunkId],
    ) -> AppResult<Vec<(KnowledgeChunkId, KnowledgeHit)>>;
}

#[async_trait]
impl KnowledgeRepository for SqliteRepository {
    async fn list_knowledge_bases(&self) -> AppResult<Vec<KnowledgeCollection>> {
        sqlx::query("SELECT * FROM kb_collections ORDER BY name,id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(collection)
            .collect()
    }
    async fn get_knowledge_base(&self, id: KnowledgeBaseId) -> AppResult<KnowledgeCollection> {
        collection(
            &sqlx::query("SELECT * FROM kb_collections WHERE id=?")
                .bind(id.to_string())
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
        )
    }
    async fn save_knowledge_base(&self, c: &KnowledgeCollection) -> AppResult<()> {
        write_base(&mut *self.pool.acquire().await.map_err(db)?, c, false).await
    }
    async fn delete_knowledge_base(&self, id: KnowledgeBaseId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM kb_collections WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "knowledge base",
        )
    }
    async fn update_kb_position(&self, id: KnowledgeBaseId, x: f32, y: f32) -> AppResult<()> {
        super::validate_position(x, y)?;
        changed(
            sqlx::query("UPDATE kb_collections SET canvas_x=?,canvas_y=? WHERE id=?")
                .bind(x)
                .bind(y)
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "knowledge base",
        )
    }
    async fn knowledge_counts(&self) -> AppResult<HashMap<KnowledgeBaseId, u32>> {
        sqlx::query("SELECT collection_id, COUNT(*) n FROM kb_documents GROUP BY collection_id")
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|r| {
                Ok((
                    KnowledgeBaseId(codec::id(r, "collection_id").map_err(db)?),
                    r.try_get("n").map_err(db)?,
                ))
            })
            .collect()
    }
    async fn knowledge_documents(&self, id: KnowledgeBaseId) -> AppResult<Vec<KnowledgeDocument>> {
        sqlx::query("SELECT * FROM kb_documents WHERE collection_id=? ORDER BY created_at DESC,id")
            .bind(id.to_string())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|r| {
                Ok(KnowledgeDocument {
                    id: KnowledgeDocumentId(codec::id(r, "id").map_err(db)?),
                    collection_id: id,
                    title: r.try_get("title").map_err(db)?,
                    sha256: r.try_get("sha256").map_err(db)?,
                    source_kind: match r.try_get("source_kind").map_err(db)? {
                        "File" => KnowledgeSource::File,
                        "Chat" => KnowledgeSource::Chat,
                        _ => return Err(invalid()),
                    },
                    chunk_count: r.try_get("chunk_count").map_err(db)?,
                    byte_len: r.try_get("byte_len").map_err(db)?,
                    created_at: r.try_get("created_at").map_err(db)?,
                })
            })
            .collect()
    }
    async fn knowledge_populated(&self, id: KnowledgeBaseId) -> AppResult<bool> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM kb_documents WHERE collection_id=?)")
            .bind(id.to_string())
            .fetch_one(&self.pool)
            .await
            .map_err(db)
    }
    async fn has_knowledge_document(&self, id: KnowledgeBaseId, sha: &str) -> AppResult<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM kb_documents WHERE collection_id=? AND sha256=?)",
        )
        .bind(id.to_string())
        .bind(sha)
        .fetch_one(&self.pool)
        .await
        .map_err(db)
    }
    async fn insert_knowledge_document(
        &self,
        d: &KnowledgeDocument,
        backend: &EmbeddingBackend,
        chunks: &[KnowledgeChunk],
        key: &str,
        vectors: &[Vec<f32>],
    ) -> AppResult<bool> {
        if chunks.len() != d.chunk_count as usize
            || d.title.trim().is_empty()
            || looks_secret(&d.title)
            || d.title.contains(char::is_control)
            || !d.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let stored: String = sqlx::query_scalar("SELECT embedding FROM kb_collections WHERE id=?")
            .bind(d.collection_id.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if stored != encode(backend)? {
            return Err(stale());
        }
        let result=sqlx::query("INSERT INTO kb_documents(id,collection_id,title,sha256,source_kind,chunk_count,byte_len,created_at) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(collection_id,sha256) DO NOTHING")
    .bind(d.id.to_string()).bind(d.collection_id.to_string()).bind(&d.title).bind(&d.sha256).bind(super::tag(d.source_kind)?)
    .bind(d.chunk_count).bind(i64::try_from(d.byte_len).map_err(|_|invalid())?).bind(d.created_at).execute(&mut *tx).await.map_err(db)?;
        if result.rows_affected() == 0 {
            tx.rollback().await.map_err(db)?;
            return Ok(false);
        }
        for (i, ch) in chunks.iter().enumerate() {
            sqlx::query("INSERT INTO kb_chunks(id,document_id,collection_id,chunk_index,content,char_len) VALUES(?,?,?,?,?,?)")
        .bind(ch.id.to_string()).bind(d.id.to_string()).bind(d.collection_id.to_string()).bind(i as i64).bind(&ch.content)
        .bind(ch.content.chars().count() as i64).execute(&mut *tx).await.map_err(db)?;
        }
        put_vectors(&mut tx, chunks, key, vectors).await?;
        tx.commit().await.map_err(db)?;
        Ok(true)
    }
    async fn delete_knowledge_document(&self, id: KnowledgeDocumentId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM kb_documents WHERE id=?")
                .bind(id.to_string())
                .execute(&self.pool)
                .await,
            "knowledge document",
        )
    }
    async fn knowledge_chunks(&self, id: KnowledgeBaseId) -> AppResult<Vec<KnowledgeChunk>> {
        sqlx::query("SELECT id,content FROM kb_chunks WHERE collection_id=? ORDER BY seq")
            .bind(id.to_string())
            .fetch_all(&self.pool)
            .await
            .map_err(db)?
            .iter()
            .map(|r| {
                Ok(KnowledgeChunk {
                    id: KnowledgeChunkId(codec::id(r, "id").map_err(db)?),
                    content: r.try_get("content").map_err(db)?,
                })
            })
            .collect()
    }
    async fn replace_knowledge_index(
        &self,
        prior: &KnowledgeCollection,
        c: &KnowledgeCollection,
        chunks: &[KnowledgeChunk],
        key: &str,
        vectors: &[Vec<f32>],
    ) -> AppResult<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
        let current = collection(
            &sqlx::query("SELECT * FROM kb_collections WHERE id=?")
                .bind(c.id.to_string())
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?,
        )?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM kb_chunks WHERE collection_id=?")
            .bind(c.id.to_string())
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        if &current != prior || count != chunks.len() as i64 {
            return Err(stale());
        }
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT id FROM kb_chunks WHERE collection_id=? ORDER BY seq")
                .bind(c.id.to_string())
                .fetch_all(&mut *tx)
                .await
                .map_err(db)?;
        if ids
            .iter()
            .zip(chunks)
            .any(|(id, ch)| *id != ch.id.to_string())
        {
            return Err(stale());
        }
        write_base(&mut tx, c, true).await?;
        put_vectors(&mut tx, chunks, key, vectors).await?;
        tx.commit().await.map_err(db)
    }
    async fn link_kb_agent(&self, link: KnowledgeAgentLink) -> AppResult<()> {
        if !(1..=20).contains(&link.top_k) {
            return Err(AppError::Validation("Top-K must be 1–20".into()));
        }
        sqlx::query("INSERT INTO kb_agent_links(collection_id,agent_id,top_k) VALUES(?,?,?) ON CONFLICT(collection_id,agent_id) DO UPDATE SET top_k=excluded.top_k")
.bind(link.collection_id.to_string()).bind(link.agent_id.to_string()).bind(link.top_k).execute(&self.pool).await.map_err(db)?;
        Ok(())
    }
    async fn unlink_kb_agent(&self, id: KnowledgeBaseId, agent: AgentId) -> AppResult<()> {
        changed(
            sqlx::query("DELETE FROM kb_agent_links WHERE collection_id=? AND agent_id=?")
                .bind(id.to_string())
                .bind(agent.to_string())
                .execute(&self.pool)
                .await,
            "knowledge link",
        )
    }
    async fn knowledge_links(&self, agent: Option<AgentId>) -> AppResult<Vec<KnowledgeAgentLink>> {
        sqlx::query("SELECT * FROM kb_agent_links WHERE ?1 IS NULL OR agent_id=?1 ORDER BY collection_id,agent_id").bind(agent.map(|a|a.to_string())).fetch_all(&self.pool).await.map_err(db)?.iter().map(|r|Ok(KnowledgeAgentLink{
    collection_id:KnowledgeBaseId(codec::id(r,"collection_id").map_err(db)?),agent_id:AgentId(codec::id(r,"agent_id").map_err(db)?),top_k:r.try_get("top_k").map_err(db)?
})).collect()
    }
    async fn knowledge_fts(
        &self,
        id: KnowledgeBaseId,
        q: &str,
        limit: u32,
    ) -> AppResult<Vec<KnowledgeChunkId>> {
        let query = fts_query(q);
        if query.is_empty() {
            return Ok(vec![]);
        }
        sqlx::query("SELECT chunk_id FROM kb_chunks_fts WHERE kb_chunks_fts MATCH ? AND collection_id=? ORDER BY bm25(kb_chunks_fts),chunk_id LIMIT ?")
.bind(query).bind(id.to_string()).bind(limit).fetch_all(&self.pool).await.map_err(db)?.iter().map(|r|Ok(KnowledgeChunkId(codec::id(r,"chunk_id").map_err(db)?))).collect()
    }
    async fn knowledge_vectors(
        &self,
        id: KnowledgeBaseId,
        key: &str,
        dim: u32,
        after: i64,
    ) -> AppResult<Vec<VectorRow>> {
        sqlx::query(
            "SELECT c.seq,c.id,e.vector FROM kb_chunks c JOIN kb_embeddings e ON e.chunk_id=c.id
 WHERE c.collection_id=? AND c.seq>? AND e.model_key=? AND e.dim=? ORDER BY c.seq LIMIT 256",
        )
        .bind(id.to_string())
        .bind(after)
        .bind(key)
        .bind(dim)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?
        .iter()
        .map(|r| {
            let bytes: &[u8] = r.try_get("vector").map_err(db)?;
            let vector = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            Ok(VectorRow {
                seq: r.try_get("seq").map_err(db)?,
                id: KnowledgeChunkId(codec::id(r, "id").map_err(db)?),
                vector,
            })
        })
        .collect()
    }
    async fn knowledge_hits(
        &self,
        id: KnowledgeBaseId,
        ids: &[KnowledgeChunkId],
    ) -> AppResult<Vec<(KnowledgeChunkId, KnowledgeHit)>> {
        sqlx::query("SELECT c.id,c.document_id,c.chunk_index,c.content,d.title,b.name FROM kb_chunks c JOIN kb_documents d ON c.document_id=d.id JOIN kb_collections b ON b.id=c.collection_id WHERE c.collection_id=? AND c.id IN (SELECT value FROM json_each(?))")
.bind(id.to_string()).bind(encode(&ids)?).fetch_all(&self.pool).await.map_err(db)?.iter().map(|r|Ok((KnowledgeChunkId(codec::id(r,"id").map_err(db)?),KnowledgeHit{
collection_id:id,collection_name:r.try_get("name").map_err(db)?,document_id:KnowledgeDocumentId(codec::id(r,"document_id").map_err(db)?),document_title:r.try_get("title").map_err(db)?,chunk_index:r.try_get("chunk_index").map_err(db)?,content:r.try_get("content").map_err(db)?,score:0.
}))).collect()
    }
}
