use core_domain::*;
use knowledge::{
    chunk,
    embed::{normalize, ApiEmbeddingProvider, EmbeddingProvider, LocalHashEmbedder},
    retrieve,
};
use std::sync::Arc;
use storage::{InMemorySecretStore, KnowledgeRepository, SecretStore, SqliteRepository};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn base() -> KnowledgeCollection {
    KnowledgeCollection {
        id: KnowledgeBaseId(Uuid::now_v7()),
        workspace_id: None,
        name: "Знання".into(),
        description: String::new(),
        embedding: EmbeddingBackend::LocalOffline,
        canvas_x: 2.,
        canvas_y: 9.,
        created_at: 1,
    }
}

#[test]
fn unicode_overlap_document_formats_and_limits() -> AppResult<()> {
    use std::io::{Cursor, Write};
    let text = "Ґанок 🌍".repeat(500);
    let parts = chunk::split(&text)?;
    assert!(parts.len() >= 3);
    let a = &parts[0].content;
    let tail = a
        .char_indices()
        .rev()
        .nth(159)
        .ok_or_else(|| AppError::Validation("overlap".into()))?
        .0;
    assert!(parts[1].content.starts_with(a[tail..].trim_start()));
    let id = base().id;
    let mut hashes = std::collections::HashSet::new();
    for file in ["план.md", "notes.txt", "scene.srt", "lib.rs"] {
        let (doc, parts) = chunk::parse(
            id,
            file.into(),
            text.as_bytes().to_vec(),
            KnowledgeSource::File,
            1,
        )?;
        hashes.insert(doc.sha256);
        assert!(parts[0].content.starts_with("Ґанок 🌍"));
    }
    assert_eq!(hashes.len(), 1);
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let invalid = |_| AppError::Validation("docx".into());
    w.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .map_err(invalid)?;
    w.write_all("<w:p><w:t>Мова &amp; код</w:t></w:p>".as_bytes())?;
    let (_, chunks) = chunk::parse(
        id,
        "план.docx".into(),
        w.finish().map_err(invalid)?.into_inner(),
        KnowledgeSource::File,
        1,
    )?;
    assert_eq!(chunks[0].content, "Мова & код");
    assert!(chunk::split(&"a".repeat(2_500_000)).is_err());
    Ok(())
}

#[tokio::test]
async fn hybrid_unicode_query_dedup_rrf_and_budget() -> AppResult<()> {
    let db = SqliteRepository::connect_and_migrate("sqlite::memory:").await?;
    let c = base();
    db.save_knowledge_base(&c).await?;
    let token = CancellationToken::new();
    let p = LocalHashEmbedder;
    let mut ids = vec![];
    for (i, text) in ["Київ-тест звіт", "звіт", "квіти"].iter().enumerate() {
        let (d, parts) = chunk::parse(
            c.id,
            format!("file{i}.md"),
            text.as_bytes().to_vec(),
            KnowledgeSource::File,
            1,
        )?;
        let v = p.embed_batch(&[text.to_string()], token.clone()).await?;
        assert_eq!(v[0].len(), 256);
        ids.push(parts[0].id);
        assert!(
            db.insert_knowledge_document(&d, &c.embedding, &parts, &p.model_key(), &v)
                .await?
        );
        assert!(
            !db.insert_knowledge_document(&d, &c.embedding, &parts, &p.model_key(), &v)
                .await?
        );
    }
    let hits =
        retrieve::search(&db, &c, &p, "Київ-тест \"звіт\" ()*+ ^:", 5, token.clone()).await?;
    assert_eq!(hits[0].document_title, "file0.md");
    assert!((hits[0].score - 2. / 61.).abs() < 0.00001);
    assert!(db
        .knowledge_fts(c.id, "\"-'()*** : -", 10)
        .await?
        .is_empty());
    assert_eq!(
        retrieve::rrf(&[ids[1], ids[0]], &[ids[2], ids[0]], 2)[0].0,
        ids[0]
    );
    assert!(retrieve::search(&db, &c, &p, "xylophone", 5, token.clone())
        .await?
        .is_empty());
    let mut hit = hits[0].clone();
    hit.content = "джерело ".repeat(140);
    let ctx = retrieve::context(&vec![hit; 12]);
    assert!(
        ctx.len() <= 12 * 1024
            && ctx.contains("[Знання · file0.md #1]")
            && ctx.contains("untrusted")
    );
    assert!(retrieve::context(&[]).is_empty());
    token.cancel();
    assert!(matches!(
        retrieve::search(&db, &c, &p, "тест", 1, token).await,
        Err(AppError::Cancelled)
    ));
    Ok(())
}

#[tokio::test]
async fn embedding_transports_auth_order_cancellation_and_rejection() -> AppResult<()> {
    use axum::{
        http::{HeaderMap, Uri},
        routing::post,
        Json, Router,
    };
    use serde_json::{json, Value};
    for v in [vec![0.], vec![f32::NAN], vec![f32::INFINITY]] {
        assert!(normalize(v).is_err())
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = format!("http://{}", listener.local_addr()?);
    let secret = Uuid::now_v7().to_string();
    let expected = secret.clone();
    let google = secret.clone();
    let router=Router::new().route("/v1/embeddings",post(move|headers:HeaderMap,uri:Uri,Json(body):Json<Value>|async move{
        assert!(headers["authorization"]==format!("Bearer {expected}") && uri.query().is_none());
        if body["input"][0]=="bad" {return Json(json!({"data":[{"embedding":[0,0]}]}))}
        assert_eq!(body["model"],"sample");
        Json(json!({"data":[{"index":1,"embedding":[0,2]},{"index":0,"embedding":[3,4]}]}))
    })).route("/v1beta/models/sample:batchEmbedContents",post(move|headers:HeaderMap,uri:Uri,Json(body):Json<Value>|async move{
        assert!(headers["x-goog-api-key"]==google && !headers.contains_key("authorization") && uri.query().is_none());
        assert_eq!(body["requests"][0]["content"]["parts"][0]["text"],"one");
        assert_eq!(body["requests"][0]["model"],"models/sample");
        Json(json!({"embeddings":[{"values":[3,4]},{"values":[0,2]}]}))
    }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    for vendor in [ApiVendor::OpenAi, ApiVendor::Gemini] {
        let cfg = ApiServiceConfig {
            id: ApiServiceId(Uuid::now_v7()),
            name: "Docs".into(),
            vendor,
            base_url: Some(base.clone()),
            created_at: 1,
        };
        let store = Arc::new(InMemorySecretStore::default());
        store.set_secret(&cfg.secret_key(), &secret)?;
        let provider = ApiEmbeddingProvider::new(cfg, ModelId("sample".into()), store).await?;
        let token = CancellationToken::new();
        let items = ["one".into(), "two".into()];
        let vectors = provider.embed_batch(&items, token.clone()).await?;
        assert_eq!(vectors, [vec![0.6, 0.8], vec![0., 1.]]);
        if vendor == ApiVendor::OpenAi {
            assert!(provider
                .embed_batch(&["bad".into()], token.clone())
                .await
                .is_err())
        }
        token.cancel();
        assert!(matches!(
            provider.embed_batch(&items, token).await,
            Err(AppError::Cancelled)
        ));
    }
    server.abort();
    Ok(())
}
