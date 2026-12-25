use core_domain::*;
use sqlx::{migrate::Migrate, Connection};
use storage::{KnowledgeRepository, SqliteRepository};
use uuid::Uuid;

fn db(e: sqlx::Error) -> AppError {
    AppError::Storage(e.to_string())
}

#[tokio::test]
async fn preview_receipts_upgrade_without_changing_checksum() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("preview.db");
    let mut conn = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&file)
            .create_if_missing(true),
    )
    .await
    .map_err(db)?;
    let err = |e: sqlx::migrate::MigrateError| AppError::Storage(e.to_string());
    let migrations = sqlx::migrate!("../../migrations");
    conn.ensure_migrations_table(&migrations.table_name)
        .await
        .map_err(err)?;
    for script in migrations
        .iter()
        .filter(|s| s.version <= 14 || s.version == 16)
    {
        let mut old = script.clone();
        if old.version == 16 {
            old.version = 15;
        }
        conn.apply(&migrations.table_name, &old)
            .await
            .map_err(err)?;
    }
    sqlx::query("INSERT INTO api_usage VALUES('msg','profile',80,20,0,1234,1,1,1)")
        .execute(&mut conn)
        .await
        .map_err(db)?;
    let hash: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=15")
            .fetch_one(&mut conn)
            .await
            .map_err(db)?;
    conn.close().await.map_err(db)?;
    for _ in 0..2 {
        let repo =
            SqliteRepository::connect_and_migrate(&format!("sqlite://{}", file.display())).await?;
        assert!(repo.list_knowledge_bases().await?.is_empty());
        let check: Vec<u8> =
            sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=15")
                .fetch_one(repo.pool())
                .await
                .map_err(db)?;
        assert_eq!(hash, check);
        let cost: i64 = sqlx::query_scalar("SELECT cost_nanos FROM api_usage")
            .fetch_one(repo.pool())
            .await
            .map_err(db)?;
        assert_eq!(cost, 1234);
        repo.pool().close().await;
    }
    Ok(())
}

#[tokio::test]
async fn migration_atomic_vectors_and_fts_cascades() -> AppResult<()> {
    let repo = SqliteRepository::connect_and_migrate("sqlite::memory:").await?;
    let version: i64 =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE description='knowledge'")
            .fetch_one(repo.pool())
            .await
            .map_err(db)?;
    assert_eq!(version, 15);
    let c = KnowledgeCollection {
        id: KnowledgeBaseId(Uuid::now_v7()),
        name: "Book".into(),
        description: String::new(),
        workspace_id: None,
        embedding: EmbeddingBackend::LocalOffline,
        canvas_x: 0.,
        canvas_y: 0.,
        created_at: 1,
    };
    repo.save_knowledge_base(&c).await?;
    let d = KnowledgeDocument {
        id: KnowledgeDocumentId(Uuid::now_v7()),
        collection_id: c.id,
        title: "Project".into(),
        source_kind: KnowledgeSource::File,
        sha256: "a".repeat(64),
        chunk_count: 1,
        byte_len: 14,
        created_at: 1,
    };
    let parts = [KnowledgeChunk {
        id: KnowledgeChunkId(Uuid::now_v7()),
        content: "Україна".into(),
    }];
    assert!(repo
        .insert_knowledge_document(&d, &c.embedding, &parts, "model", &[vec![0., 0.]])
        .await
        .is_err());
    assert!(repo.knowledge_documents(c.id).await?.is_empty());
    for pass in 0..2 {
        assert!(
            repo.insert_knowledge_document(&d, &c.embedding, &parts, "model", &[vec![1., 0.]])
                .await?
        );
        assert_eq!(
            repo.knowledge_fts(c.id, "україна", 3).await?,
            vec![parts[0].id]
        );
        assert!(repo
            .knowledge_vectors(c.id, "model", 3, 0)
            .await?
            .is_empty());
        assert!(repo
            .knowledge_vectors(c.id, "wrong", 2, 0)
            .await?
            .is_empty());
        assert_eq!(
            repo.knowledge_vectors(c.id, "model", 2, 0).await?[0].vector,
            vec![1., 0.]
        );
        if pass == 0 {
            repo.delete_knowledge_document(d.id).await?
        } else {
            repo.delete_knowledge_base(c.id).await?
        }
        let remaining:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM kb_documents)+(SELECT count(*) FROM kb_chunks)+(SELECT count(*) FROM kb_embeddings)+(SELECT count(*) FROM kb_chunks_fts)").fetch_one(repo.pool()).await.map_err(db)?;
        assert_eq!(remaining, 0);
    }
    Ok(())
}
