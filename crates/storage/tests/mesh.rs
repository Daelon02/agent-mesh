mod common;

use common::*;
use core_domain::*;
use storage::{MeshRepository, SqliteRepository};
use uuid::Uuid;

fn remote() -> RemoteNodeConfig {
    RemoteNodeConfig {
        id: NodeId(Uuid::from_u128(8)),
        name: "Mac".into(),
        ws_url: "wss://node.invalid/ws/v1".into(),
        token_secret_key: "test-node-entry".into(),
        platform: NodePlatform::MacOs,
        created_at: NOW,
    }
}

fn chat(agent_id: AgentId) -> ChatThread {
    ChatThread {
        id: ChatId(agent_id.0),
        agent_id,
        title: "Thread".into(),
        external_thread_id: None,
        created_at: NOW,
    }
}

fn message(id: u128, agent: AgentId, origin: MessageOrigin) -> ChatMessage {
    ChatMessage {
        id: MessageId(Uuid::from_u128(id)),
        chat_id: chat(agent).id,
        role: MessageRole::Assistant,
        content: "Hello '世界'".into(),
        model_used: None,
        origin,
        created_at: NOW,
    }
}

#[tokio::test]
async fn desktop_auth_round_trips_without_storing_url_credentials() -> AppResult<()> {
    let db = memory().await?;
    db.create_workspace(&workspace(FIRST)).await?;
    let mut config = agent(A, FIRST, ProviderKind::Antigravity);
    config.auth_mode = AuthMode::LocalDesktop {
        endpoint: None,
        session: SessionState::Disconnected,
    };
    db.create_agent(&config).await?;
    assert_eq!(
        db.get_agent(A).await?.auth_mode.channel(),
        AuthChannel::LocalDesktop
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let address = listener.local_addr()?;
    config.auth_mode = AuthMode::LocalDesktop {
        endpoint: Some(format!("http://{address}/local")),
        session: SessionState::Ready,
    };
    db.update_agent(&config).await?;
    let saved = db.get_agent(A).await?;
    assert_eq!(saved, config);
    config.auth_mode = AuthMode::LocalDesktop {
        endpoint: Some(format!("http://user@{address}/local")),
        session: SessionState::Ready,
    };
    assert!(matches!(
        db.update_agent(&config).await,
        Err(AppError::Storage(_))
    ));
    assert_eq!(db.get_agent(A).await?, saved);
    Ok(())
}

#[tokio::test]
async fn crud_and_canvas_preserve_fields() -> AppResult<()> {
    let db = memory().await?;
    let mut project = workspace(FIRST);
    db.create_workspace(&project).await?;
    assert_eq!(db.get_workspace(FIRST).await?, project);
    project.name = "renamed".into();
    db.update_workspace(&project).await?;
    assert_eq!(db.list_workspaces().await?, [project]);

    let mut node = remote();
    db.create_remote_node(&node).await?;
    assert_eq!(db.get_remote_node(node.id).await?, node);
    node.name = "Updated".into();
    node.platform = NodePlatform::Windows;
    db.update_remote_node(&node).await?;
    assert_eq!(db.list_remote_nodes().await?, [node]);

    let mut config = agent(A, FIRST, ProviderKind::Gemini);
    db.create_agent(&config).await?;
    assert_eq!(db.get_agent(A).await?, config);
    config.auth_mode = AuthMode::ApiKey {
        secret_key_name: "fixture-entry".into(),
    };
    config.node_target = NodeTarget::Remote {
        node_id: remote().id,
    };
    config.selected_model = Some(ModelId("model-1".into()));
    db.update_agent(&config).await?;
    assert!(matches!(
        db.delete_remote_node(remote().id).await,
        Err(AppError::Storage(_))
    ));
    db.update_agent_position(A, 2.5, -3.5).await?;
    (config.canvas_x, config.canvas_y) = (2.5, -3.5);
    assert_eq!(db.list_agents(FIRST).await?, [config]);

    let mut thread = chat(A);
    db.create_chat(&thread).await?;
    assert_eq!(db.get_chat(thread.id).await?, thread);
    thread.title = "new title".into();
    thread.external_thread_id = Some("external".into());
    db.update_chat(&thread).await?;
    assert_eq!(db.list_chats(A).await?, [thread]);

    let mut msg = message(10, A, MessageOrigin::Direct);
    assert!(db.insert_message(&msg).await?);
    assert!(matches!(
        db.insert_message(&msg).await,
        Err(AppError::Storage(_))
    ));
    msg.role = MessageRole::User;
    msg.content = "Edited".into();
    msg.model_used = Some(ModelId("model-1".into()));
    db.update_message(&msg).await?;
    assert_eq!(db.get_message(msg.id).await?, msg);
    db.delete_message(msg.id).await?;
    assert!(matches!(
        db.get_message(msg.id).await,
        Err(AppError::NotFound(_))
    ));
    db.delete_chat(chat(A).id).await?;
    db.delete_agent(A).await?;
    db.delete_remote_node(remote().id).await?;
    db.delete_workspace(FIRST).await?;
    assert!(db.list_chats(A).await?.is_empty());
    assert!(db.list_remote_nodes().await?.is_empty());
    assert!(db.list_workspaces().await?.is_empty());
    assert!(db.list_all_agents().await?.is_empty());
    assert!(matches!(
        db.update_agent_position(A, 0.0, 0.0).await,
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        db.delete_workspace(FIRST).await,
        Err(AppError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn internal_and_cross_project_edges_form_one_dag() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    assert_eq!(db.list_all_agents().await?.len(), 3);
    assert_eq!(
        db.list_agents(SECOND).await?,
        [agent(C, SECOND, ProviderKind::ClaudeDesktop)]
    );
    let local = edge(10, A, B, Some(FIRST));
    let mut cross = edge(11, B, C, None);
    assert!(matches!(
        db.create_edge(&edge(30, A, B, None)).await,
        Err(AppError::Graph(_))
    ));
    assert!(matches!(
        db.create_edge(&edge(31, B, C, Some(FIRST))).await,
        Err(AppError::Graph(_))
    ));
    db.create_edge(&local).await?;
    db.create_edge(&cross).await?;
    assert_eq!(db.get_edge(cross.id).await?, cross);
    assert_eq!(db.list_edges(FIRST).await?, [local]);
    assert!(db.list_edges(SECOND).await?.is_empty());
    assert_eq!(db.list_all_edges().await?.len(), 2);
    assert!(matches!(
        db.create_edge(&edge(12, C, A, None)).await,
        Err(AppError::Graph(_))
    ));
    assert!(matches!(
        db.create_edge(&edge(13, B, C, None)).await,
        Err(AppError::Storage(_))
    ));
    cross.mode = EdgeMode::Auto { max_hops: 4 };
    cross.transform_template = Some("Context {{content}}".into());
    db.update_edge(&cross).await?;
    assert_eq!(db.get_edge(cross.id).await?, cross);
    assert!(matches!(
        db.update_edge(&edge(11, B, A, Some(FIRST))).await,
        Err(AppError::Graph(_))
    ));
    assert_eq!(db.get_edge(cross.id).await?, cross);
    db.delete_edge(cross.id).await?;
    assert!(matches!(
        db.get_edge(cross.id).await,
        Err(AppError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn local_link_checks_cross_project_paths_and_excludes_the_replaced_edge() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    db.create_edge(&edge(31, A, C, None)).await?;
    db.create_edge(&edge(32, C, B, None)).await?;
    assert!(matches!(
        db.create_edge(&edge(33, B, A, Some(FIRST))).await,
        Err(AppError::Graph(_))
    ));
    assert!(matches!(
        db.update_edge(&edge(31, A, C, Some(FIRST))).await,
        Err(AppError::Graph(_))
    ));
    let reversed = edge(31, C, A, None);
    db.update_edge(&reversed).await?;
    assert_eq!(db.get_edge(reversed.id).await?, reversed);
    db.create_edge(&edge(33, B, A, Some(FIRST))).await?;
    assert_eq!(db.list_all_edges().await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn invalid_input_does_not_reach_persistent_configuration() -> AppResult<()> {
    let db = memory().await?;
    let mut node = remote();
    node.ws_url.push_str("?access_token=fixture");
    assert!(matches!(
        db.create_remote_node(&node).await,
        Err(AppError::Storage(_))
    ));
    assert!(db.list_remote_nodes().await?.is_empty());
    projects(&db).await?;
    assert!(matches!(
        db.update_agent_position(A, f32::NAN, 0.0).await,
        Err(AppError::Storage(_))
    ));
    assert_eq!(
        db.get_agent(A).await?,
        agent(A, FIRST, ProviderKind::Antigravity)
    );
    Ok(())
}

#[tokio::test]
async fn delivery_is_idempotent_and_cascades_are_project_scoped() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    db.create_chat(&chat(A)).await?;
    db.create_chat(&chat(C)).await?;
    let cross = edge(12, A, C, None);
    db.create_edge(&cross).await?;
    db.create_edge(&edge(13, A, B, Some(FIRST))).await?;
    let original = message(21, A, MessageOrigin::Direct);
    assert!(db.insert_message(&original).await?);
    assert!(
        db.insert_message(&message(22, A, MessageOrigin::Direct))
            .await?
    );
    let origin = MessageOrigin::Forwarded {
        source_message_id: original.id,
        source_edge_id: cross.id,
    };
    assert!(matches!(
        db.insert_message(&message(23, A, origin)).await,
        Err(AppError::Storage(_))
    ));
    let delivered = message(24, C, origin);
    assert!(db.insert_message(&delivered).await?);
    assert!(!db.insert_message(&delivered).await?);
    assert!(!db.insert_message(&message(25, C, origin)).await?);
    assert_eq!(db.get_message(delivered.id).await?, delivered);
    db.delete_workspace(FIRST).await?;
    assert!(db.list_agents(FIRST).await?.is_empty());
    assert!(db.list_chats(A).await?.is_empty());
    assert!(db.list_messages(chat(A).id).await?.is_empty());
    assert!(db.list_all_edges().await?.is_empty());
    assert_eq!(db.list_messages(chat(C).id).await?, [delivered]);
    assert!(!db.insert_message(&message(26, C, origin)).await?);
    db.delete_workspace(SECOND).await?;
    assert!(db.list_messages(chat(C).id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn database_rejects_both_partial_lineages() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    db.create_chat(&chat(A)).await?;
    for (source, edge) in [(Some("source"), None), (None, Some("edge"))] {
        let result = sqlx::query(
            "INSERT INTO messages (id, chat_id, role, content, source_message_id,
                    source_edge_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::nil().to_string())
        .bind(chat(A).id.to_string())
        .bind("User")
        .bind("body")
        .bind(source)
        .bind(edge)
        .bind(NOW)
        .execute(db.pool())
        .await;
        assert!(
            matches!(&result, Err(sqlx::Error::Database(err)) if err.is_check_violation()
            && err.message().contains("source_message_id IS NULL) = (source_edge_id IS NULL")),
            "{result:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn model_cache_replaces_one_scope_and_rolls_back_failed_refresh() -> AppResult<()> {
    let db = memory().await?;
    let node = remote();
    db.create_remote_node(&node).await?;
    let local = NodeTarget::Local;
    let remote = NodeTarget::Remote { node_id: node.id };
    let provider = ProviderKind::ClaudeDesktop;
    let channel = AuthChannel::WebSubscription;
    let model = |name: &str| ModelDescriptor {
        provider_kind: provider,
        auth_channel: channel,
        model_id: ModelId(name.into()),
        display_name: name.into(),
        tier_hint: Some("pro".into()),
    };
    db.cache_models(provider, channel, local, &[model("a")], NOW)
        .await?;
    db.cache_models(provider, channel, remote, &[model("b")], NOW)
        .await?;
    assert!(matches!(
        db.cache_models(provider, channel, local, &[model("c"), model("c")], NOW)
            .await,
        Err(AppError::Storage(_))
    ));
    assert_eq!(
        db.load_cached_models(provider, channel, local).await?,
        [model("a")]
    );
    assert!(db
        .load_cached_models(provider, AuthChannel::ApiKey, local)
        .await?
        .is_empty());
    assert!(db
        .load_cached_models(ProviderKind::ChatGpt, channel, local)
        .await?
        .is_empty());
    db.cache_models(provider, channel, local, &[], NOW).await?;
    assert!(db
        .load_cached_models(provider, channel, local)
        .await?
        .is_empty());
    assert_eq!(
        db.load_cached_models(provider, channel, remote).await?,
        [model("b")]
    );
    db.delete_remote_node(node.id).await?;
    assert!(db
        .load_cached_models(provider, channel, remote)
        .await?
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn file_database_uses_wal_and_serializes_competing_edges() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let url = format!("sqlite://{}", dir.path().join("mesh.db").display());
    let db = SqliteRepository::connect_and_migrate(&url).await?;
    let (mode, fk): (String, i64) = sqlx::query_as(
        "SELECT journal_mode, foreign_keys FROM pragma_journal_mode, pragma_foreign_keys",
    )
    .fetch_one(db.pool())
    .await
    .map_err(|e| AppError::Storage(e.to_string()))?;
    assert_eq!(mode, "wal");
    assert_eq!(fk, 1);
    projects(&db).await?;
    let forward = edge(10, A, C, None);
    let reverse = edge(11, C, A, None);
    let pair = tokio::join!(db.create_edge(&forward), db.create_edge(&reverse));
    assert!(
        matches!(
            &pair,
            (Ok(()), Err(AppError::Graph(_))) | (Err(AppError::Graph(_)), Ok(()))
        ),
        "{pair:?}"
    );
    db.pool().close().await;
    let reopened = SqliteRepository::connect_and_migrate(&url).await?;
    assert_eq!(reopened.list_all_edges().await?.len(), 1);
    reopened.pool().close().await;
    Ok(())
}

#[tokio::test]
async fn attachment_receipts_are_atomic_scoped_and_cascade() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    db.create_chat(&chat(A)).await?;
    db.create_chat(&chat(B)).await?;
    let mut m = message(99, A, MessageOrigin::Direct);
    m.role = MessageRole::User;
    let text = AttachmentPreview {
        name: "notes.md".into(),
        size: 37,
        thumbnail: None,
    };
    let mut image = AttachmentPreview {
        name: "picture.png".into(),
        size: 128,
        thumbnail: Some(vec![0; 3].into()),
    };
    assert!(db
        .insert_with_previews(&m, &[text.clone(), image.clone()])
        .await
        .is_err());
    assert!(db.list_messages(m.chat_id).await?.is_empty());
    image.thumbnail = Some(vec![1; (4 * PREVIEW_SIDE * PREVIEW_SIDE) as usize].into());
    let image_bytes = b"stored-image";
    let rows = [
        storage::AttachmentRecord {
            preview: &text,
            image: None,
            text: Some("Привіт 🌍"),
            original: None,
        },
        storage::AttachmentRecord {
            preview: &image,
            image: Some(image_bytes),
            text: None,
            original: None,
        },
    ];
    assert!(db.insert_with_attachments(&m, &rows).await?);
    assert_eq!(
        db.attachment_text(m.id, 0).await?.as_deref(),
        Some("Привіт 🌍")
    );
    assert_eq!(
        db.attachment_bytes(m.id, 0).await?.as_deref(),
        Some("Привіт 🌍".as_bytes())
    );
    assert!(db.attachment_image(m.id, 0).await?.is_none());
    assert_eq!(
        db.attachment_image(m.id, 1).await?.as_deref(),
        Some(image_bytes.as_slice())
    );
    let rows = db.attachment_previews(m.chat_id).await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, m.id);
    assert_eq!(rows[0].1.name, "notes.md");
    assert!(rows[1].1.thumbnail.is_some());
    assert!(db.attachment_previews(chat(B).id).await?.is_empty());
    db.delete_message(m.id).await?;
    assert!(db.attachment_image(m.id, 1).await?.is_none());
    assert!(db.attachment_bytes(m.id, 0).await?.is_none());
    assert!(db.insert_with_previews(&m, &[]).await?);
    assert!(db.attachment_previews(m.chat_id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn draft_files_keep_order_and_failed_commit_preserves_input() -> AppResult<()> {
    let db = memory().await?;
    projects(&db).await?;
    let chat = chat(A);
    db.create_chat(&chat).await?;
    let files = [
        Attachment {
            preview: AttachmentPreview {
                name: "report.pdf".into(),
                size: 4,
                thumbnail: None,
            },
            body: AttachmentBody::Document {
                text: "Звіт".into(),
                original: b"%PDF".as_slice().into(),
            },
        },
        Attachment {
            preview: AttachmentPreview {
                name: "photo.jpg".into(),
                size: 3,
                thumbnail: None,
            },
            body: AttachmentBody::Jpeg([255, 216, 255].as_slice().into()),
        },
    ];
    db.save_draft(chat.id, "", Some(&files)).await?;
    db.save_draft(chat.id, "Updated", None).await?;
    let mut m = message(99, A, MessageOrigin::Direct);
    m.role = MessageRole::User;
    let mut invalid = files[0].preview.clone();
    invalid.size = 0;
    let bad = storage::AttachmentRecord {
        preview: &invalid,
        text: None,
        original: None,
        image: None,
    };
    assert!(db.commit_input(&m, &[bad], Some(chat.id)).await.is_err());
    let draft = db.load_draft(chat.id).await?;
    assert_eq!(draft.text, "Updated");
    assert_eq!(draft.files.len(), 2);
    assert_eq!(draft.files[0].body.original(), Some(b"%PDF".as_slice()));
    assert_eq!(draft.files[0].body.text(), Some("Звіт"));
    assert!(matches!(draft.files[1].body, AttachmentBody::Jpeg(_)));
    assert!(db.list_messages(chat.id).await?.is_empty());
    db.save_draft(chat.id, "", Some(&[])).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_drafts WHERE chat_id = ?")
        .bind(chat.id.to_string())
        .fetch_one(db.pool())
        .await
        .map_err(|e| AppError::Storage(e.to_string()))?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn bulk_discard_rolls_back_on_error_and_persists_after_reopen() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let url = format!("sqlite://{}", dir.path().join("drafts.db").display());
    let db = SqliteRepository::connect_and_migrate(&url).await?;
    projects(&db).await?;
    for agent in [A, B, C] {
        db.create_chat(&chat(agent)).await?;
    }
    let ids = [chat(A).id, chat(B).id];
    let file = Attachment {
        preview: AttachmentPreview {
            name: "notes.md".into(),
            size: 4,
            thumbnail: None,
        },
        body: AttachmentBody::Text("note".into()),
    };
    db.save_draft(ids[0], "", Some(&[file])).await?;
    db.save_draft(ids[1], "blocked", None).await?;
    db.save_draft(chat(C).id, "keep", None).await?;
    sqlx::query(
        "CREATE TRIGGER reject_second BEFORE DELETE ON chat_drafts
                 WHEN OLD.content = 'blocked' BEGIN SELECT RAISE(ABORT, 'test rollback'); END",
    )
    .execute(db.pool())
    .await
    .map_err(|e| AppError::Storage(e.to_string()))?;
    assert!(db.discard_drafts(&ids).await.is_err());
    assert_eq!(db.load_draft(ids[0]).await?.files.len(), 1);
    assert_eq!(db.load_draft(ids[1]).await?.text, "blocked");
    db.save_draft(ids[1], "now ready", None).await?;
    db.discard_drafts(&ids).await?;
    db.pool().close().await;
    let reopened = SqliteRepository::connect_and_migrate(&url).await?;
    assert_eq!(
        reopened.draft_previews().await?,
        [(chat(C).id, "keep".to_owned())]
    );
    let attachments: i64 = sqlx::query_scalar("SELECT count(*) FROM draft_attachments")
        .fetch_one(reopened.pool())
        .await
        .map_err(|e| AppError::Storage(e.to_string()))?;
    assert_eq!(attachments, 0);
    for id in ids {
        assert_eq!(reopened.get_chat(id).await?.id, id);
    }
    reopened.pool().close().await;
    Ok(())
}

#[tokio::test]
async fn app_settings_upgrade_from_v11_and_round_trip() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let url = format!("sqlite://{}", dir.path().join("settings.db").display());
    use sqlx::{migrate::Migrate, Connection};
    let sql_err = |e: sqlx::Error| AppError::Storage(e.to_string());
    let migration_err = |e: sqlx::migrate::MigrateError| AppError::Storage(e.to_string());
    let mut legacy = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new()
            .filename(dir.path().join("settings.db"))
            .create_if_missing(true),
    )
    .await
    .map_err(sql_err)?;
    let migrations = sqlx::migrate!("../../migrations");
    legacy
        .ensure_migrations_table(&migrations.table_name)
        .await
        .map_err(migration_err)?;
    for script in migrations.iter().filter(|m| m.version <= 11) {
        legacy
            .apply(&migrations.table_name, script)
            .await
            .map_err(migration_err)?;
    }
    let checksum = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT checksum FROM _sqlx_migrations WHERE version = 9 AND description = 'chat forks'",
    )
    .fetch_one(&mut legacy)
    .await
    .map_err(sql_err)?;
    let id = chat(A).id;
    sqlx::query("INSERT INTO workspaces VALUES (?, ?, ?)")
        .bind("ws")
        .bind("Project")
        .bind(NOW)
        .execute(&mut legacy)
        .await
        .map_err(sql_err)?;
    sqlx::query("INSERT INTO agents (id, workspace_id, name, provider_kind, auth_mode_json, node_target_json, system_prompt, canvas_x, canvas_y, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")
        .bind(A.to_string()).bind("ws").bind("Agent").bind("ChatGpt").bind("{}").bind(r#""Local""#)
        .bind("").bind(0).bind(0).bind(NOW).execute(&mut legacy).await.map_err(sql_err)?;
    sqlx::query("INSERT INTO chats (id, agent_id, title, created_at, fork_message_count) VALUES (?, ?, ?, ?, ?)")
        .bind(id.to_string()).bind(A.to_string()).bind("Fork").bind(NOW).bind(3)
        .execute(&mut legacy).await.map_err(sql_err)?;
    sqlx::query("INSERT INTO chat_drafts VALUES (?, ?)")
        .bind(id.to_string())
        .bind("Keep draft")
        .execute(&mut legacy)
        .await
        .map_err(sql_err)?;
    legacy.close().await.map_err(sql_err)?;

    let upgraded = SqliteRepository::connect_and_migrate(&url).await?;
    assert_eq!(
        sqlx::query_scalar::<_, Vec<u8>>("SELECT checksum FROM _sqlx_migrations WHERE version = 9")
            .fetch_one(upgraded.pool())
            .await
            .map_err(sql_err)?,
        checksum
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT version FROM _sqlx_migrations WHERE description = 'app settings'"
        )
        .fetch_one(upgraded.pool())
        .await
        .map_err(sql_err)?,
        12
    );
    assert_eq!(upgraded.get_chat(id).await?.id, id);
    assert_eq!(upgraded.load_draft(id).await?.text, "Keep draft");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT fork_message_count FROM chats WHERE id = ?")
            .bind(id.to_string())
            .fetch_one(upgraded.pool())
            .await
            .map_err(sql_err)?,
        3
    );
    assert!(upgraded.load_settings().await? == AppSettings::default());
    assert!(sqlx::query("INSERT INTO app_settings VALUES (?, ?, ?)")
        .bind("invalid")
        .bind("not-json")
        .bind(0)
        .execute(upgraded.pool())
        .await
        .is_err());
    sqlx::query("INSERT INTO app_settings VALUES (?, ?, ?)")
        .bind("app")
        .bind(r#"{"theme_preset":"Nord"}"#)
        .bind(NOW)
        .execute(upgraded.pool())
        .await
        .map_err(sql_err)?;
    let prior = upgraded.load_settings().await?;
    assert_eq!(prior.compaction, CompactionSettings::default());
    assert_eq!(prior.remote_control.mode, RemoteAccessMode::Disabled);
    assert_eq!(prior.ui_language, UiLanguage::English);
    assert_eq!(prior.update_check, UpdateCheck::Manual);
    assert_eq!(prior.theme_preset, ThemePreset::Nord);
    let mut settings = AppSettings {
        utility_model: None,
        api_budget: Default::default(),
        compaction: CompactionSettings {
            auto_compact_threshold: None,
            keep_recent_turns: 4,
        },
        remote_control: RemoteControlSettings {
            mode: RemoteAccessMode::Lan { port: 8787 },
            ..Default::default()
        },
        update_check: UpdateCheck::OnStartup,
        ui_language: UiLanguage::Ukrainian,
        theme_preset: ThemePreset::Nord,
        send_shortcut: SendShortcut::CtrlEnter,
        ui_font_scale: FontScale::Large,
        global_instructions: "Відповідай українською.\nCheck sources.".into(),
        default_edge_mode: EdgeMode::Auto { max_hops: 4 },
    };
    upgraded.save_settings(&settings).await?;
    upgraded.pool().close().await;
    let reopened = SqliteRepository::connect_and_migrate(&url).await?;
    assert!(reopened.load_settings().await? == settings);
    for keep in [0, 51] {
        settings.compaction.keep_recent_turns = keep;
        assert!(reopened.save_settings(&settings).await.is_err());
    }
    settings.compaction.keep_recent_turns = 4;
    settings.global_instructions = "access_token=placeholder".into();
    assert!(reopened.save_settings(&settings).await.is_err());
    settings.global_instructions.clear();
    settings.default_edge_mode = EdgeMode::Auto { max_hops: 0 };
    assert!(reopened.save_settings(&settings).await.is_err());
    assert_eq!(
        reopened.load_settings().await?.theme_preset,
        ThemePreset::Nord
    );
    reopened.pool().close().await;
    Ok(())
}
#[tokio::test]
async fn plugins_round_trip_model_bindings_and_cascade() -> AppResult<()> {
    use storage::PluginRepository;
    let r = memory().await?;
    projects(&r).await?;
    let server_id = McpServerId(A.0);
    let skill_id = SkillId(B.0);
    let s = McpServerConfig {
        id: server_id,
        name: "docs".into(),
        description: String::new(),
        transport: McpTransport::Http {
            url: "https://example.org/mcp".into(),
            auth_secret_key: Some(format!("mcp_{server_id}_bearer")),
        },
    };
    let skill = SkillRecord {
        id: skill_id,
        name: "analysis".into(),
        description: "review".into(),
        body: "Check examples".into(),
        source: "local".into(),
    };
    let src = MarketplaceSource {
        id: MarketplaceId(C.0),
        format: MarketplaceFormat::Codex,
        owner_repo: "owner/repo".into(),
        created_at: NOW,
    };
    r.save_mcp_server(&s).await?;
    r.save_skill(&skill).await?;
    r.save_marketplace(&src).await?;
    assert!(r.get_mcp_server(server_id).await? == s);
    assert!(r.get_skill(skill_id).await? == skill);
    assert!(r.get_marketplace(src.id).await? == src);
    let model = Some(ModelId("model".into()));
    let mut b = AgentMcpBinding {
        allowed_tools: None,
        agent_id: A,
        server_id,
        policy: McpApprovalPolicy::AskInInbox,
        model: model.clone(),
    };
    r.bind_mcp(&b).await?;
    assert_eq!(r.list_mcp_bindings().await?[0].allowed_tools, None);
    b.allowed_tools = Some(vec!["lookup".into()]);
    b.policy = McpApprovalPolicy::Auto;
    r.bind_mcp(&b).await?;
    let k = AgentSkillBinding {
        agent_id: B,
        skill_id,
        model,
    };
    r.bind_skill(&k).await?;
    assert!(r.list_mcp_bindings().await? == [b]);
    assert!(r.list_skill_bindings().await? == [k]);
    r.delete_agent(A).await?;
    r.delete_skill(skill_id).await?;
    assert!(r.list_mcp_bindings().await?.is_empty());
    assert!(r.list_skill_bindings().await?.is_empty());
    r.delete_marketplace(src.id).await?;
    r.delete_mcp_server(server_id).await?;
    assert!(r.list_marketplaces().await?.is_empty());
    assert!(r.list_mcp_servers().await?.is_empty());
    Ok(())
}
#[tokio::test]
async fn api_service_crud_and_profile_scoped_catalog() -> AppResult<()> {
    use storage::ApiServiceRepository;
    let db = memory().await?;
    let mut profile = ApiServiceConfig {
        id: ApiServiceId(Uuid::from_u128(3)),
        name: "Team's project".into(),
        vendor: ApiVendor::Gemini,
        base_url: None,
        created_at: NOW,
    };
    db.save_api_service(&profile).await?;
    assert_eq!(
        db.list_api_services().await?,
        std::slice::from_ref(&profile)
    );
    let mut bad = profile.clone();
    for name in [
        " ".into(),
        "a".repeat(161),
        "sk-proj-example".into(),
        "key\n".into(),
    ] {
        bad.name = name;
        assert!(db.save_api_service(&bad).await.is_err());
    }
    bad = profile.clone();
    bad.base_url = Some("https://example.invalid/?key=value".into());
    assert!(db.save_api_service(&bad).await.is_err());
    assert_eq!(db.get_api_service(profile.id).await?, profile);
    let mut a = agent(A, FIRST, profile.vendor.provider());
    a.auth_mode = AuthMode::ApiKey {
        secret_key_name: profile.secret_key(),
    };
    let model = ModelDescriptor {
        model_id: ModelId("a".into()),
        display_name: "A".into(),
        auth_channel: AuthChannel::ApiKey,
        provider_kind: a.provider_kind,
        tier_hint: None,
    };
    db.cache_api_models(&profile, std::slice::from_ref(&model), NOW)
        .await?;
    profile.name = "Renamed".into();
    db.save_api_service(&profile).await?;
    assert_eq!(
        db.load_agent_models(&a).await?,
        std::slice::from_ref(&model)
    );
    let other = ApiServiceConfig {
        id: ApiServiceId(Uuid::from_u128(4)),
        ..profile.clone()
    };
    db.save_api_service(&other).await?;
    assert!(db.api_models(&other).await?.is_empty());
    a.auth_mode = AuthMode::Subscription {
        session: SessionState::Ready,
    };
    assert!(db.load_agent_models(&a).await?.is_empty());
    profile.base_url = Some("https://example.invalid".into());
    db.save_api_service(&profile).await?;
    assert!(db.api_models(&profile).await?.is_empty());
    db.cache_api_models(&profile, &[model], NOW).await?;
    db.delete_api_service(profile.id).await?;
    assert!(db.api_models(&profile).await?.is_empty());
    assert!(matches!(
        db.get_api_service(profile.id).await,
        Err(AppError::NotFound(_))
    ));
    assert_eq!(db.list_api_services().await?, [other]);
    Ok(())
}
#[tokio::test]
async fn api_receipts_are_atomic_persistent_and_independent_of_chat_lifetime() -> AppResult<()> {
    use storage::ApiServiceRepository;
    let temp = tempfile::tempdir()?;
    let path = format!("sqlite://{}", temp.path().join("usage.db").display());
    let db = SqliteRepository::connect_and_migrate(&path).await?;
    db.create_workspace(&workspace(FIRST)).await?;
    db.create_agent(&agent(A, FIRST, ProviderKind::Gemini))
        .await?;
    db.create_chat(&chat(A)).await?;
    let a = ApiServiceId(Uuid::from_u128(123));
    let b = ApiServiceId(Uuid::from_u128(456));
    let receipt = ApiUsage {
        input_tokens: 120,
        output_tokens: 20,
        cached_tokens: 8,
        cost_nanos: 39100,
        requests: 1,
        reported: 1,
        priced: 1,
    };
    let bad = ApiUsage {
        cached_tokens: 999,
        ..receipt
    };
    let m = message(1, A, MessageOrigin::Direct);
    assert!(db
        .commit_message(&m, &[], None, Some((a, bad)))
        .await
        .is_err());
    assert!(db.list_messages(m.chat_id).await?.is_empty());
    for (id, service) in [(1, a), (2, a), (3, b)] {
        assert!(
            db.commit_message(
                &message(id, A, MessageOrigin::Direct),
                &[],
                None,
                Some((service, receipt))
            )
            .await?
        );
    }
    db.pool().close().await;
    let db = SqliteRepository::connect_and_migrate(&path).await?;
    assert_eq!(db.chat_usage(m.chat_id).await?[&m.id], receipt);
    db.delete_chat(m.chat_id).await?;
    let totals = db.api_spending().await?;
    assert_eq!(totals[&a].replies, 2);
    assert_eq!(totals[&a].usage.cost_nanos, 78200);
    assert_eq!(totals[&b].usage, receipt);
    assert_eq!(db.api_chat_spend(m.chat_id).await?, 117300);
    db.record_compaction_usage(m.chat_id, NOW + 1, a, receipt)
        .await?;
    assert_eq!(db.api_chat_spend(m.chat_id).await?, 156400);
    assert_eq!(db.api_spend_since(NOW + 1).await?, 39100);
    assert_eq!(db.api_spend_since(NOW + 2).await?, 0);
    let updated = db.api_spending().await?;
    assert_eq!(updated[&a].replies, 2);
    assert_eq!(updated[&a].usage.cost_nanos, 78200 + receipt.cost_nanos);
    Ok(())
}

#[tokio::test]
async fn migration_17_summaries_are_scoped_forked_and_cascade() -> AppResult<()> {
    let r = memory().await?;
    let version: i64 = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE description = 'context economy' AND success",
    )
    .fetch_one(r.pool())
    .await
    .map_err(|e| AppError::Storage(e.to_string()))?;
    assert_eq!(version, 17);
    projects(&r).await?;
    let source = chat(A);
    r.create_chat(&source).await?;
    r.create_chat(&chat(B)).await?;
    let first = message(101, A, MessageOrigin::Direct);
    let last = message(102, A, MessageOrigin::Direct);
    r.insert_message(&first).await?;
    r.insert_message(&last).await?;
    let mut s = ChatSummary {
        chat_id: chat(B).id,
        through_message_id: last.id,
        summary_text: "Goal".into(),
        token_estimate: 1,
        updated_at: NOW,
    };
    assert!(r.save_chat_summary(&s).await.is_err());
    s.chat_id = source.id;
    r.save_chat_summary(&s).await?;
    s.summary_text = "Plan".into();
    r.save_chat_summary(&s).await?;
    assert!(r.load_chat_summary(source.id).await?.as_ref() == Some(&s));
    s.summary_text = "password = placeholder".into();
    assert!(r.save_chat_summary(&s).await.is_err());
    for (through, included) in [(first.id, false), (last.id, true)] {
        let branch = ChatThread {
            id: ChatId(Uuid::now_v7()),
            ..source.clone()
        };
        r.fork_chat(source.id, through, &branch).await?;
        let summary = r.load_chat_summary(branch.id).await?;
        assert_eq!(summary.is_some(), included);
        if let Some(summary) = summary {
            assert_eq!(summary.summary_text, "Plan");
            assert_eq!(
                Some(summary.through_message_id),
                r.list_messages(branch.id).await?.last().map(|m| m.id)
            );
            assert_ne!(summary.through_message_id, last.id);
        }
        r.delete_chat(branch.id).await?;
        assert!(r.load_chat_summary(branch.id).await?.is_none());
    }
    r.clear_chat_summary(source.id).await?;
    assert!(r.load_chat_summary(source.id).await?.is_none());
    s.summary_text = "Goal".into();
    r.save_chat_summary(&s).await?;
    r.delete_message(last.id).await?;
    assert!(r.load_chat_summary(source.id).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn decision_quality_v18_round_trip_and_workspace_scoping() -> AppResult<()> {
    let db = memory().await?;
    let version: i64 = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE description='decision quality' AND success",
    )
    .fetch_one(db.pool())
    .await
    .map_err(|e| AppError::Storage(e.to_string()))?;
    assert_eq!(version, 18);
    projects(&db).await?;
    let mut a = db.get_agent(A).await?;
    assert_eq!(a.fan_in_policy, FanInPolicy::Immediate);
    a.fan_in_policy = FanInPolicy::WaitForAllUpstream;
    db.update_agent(&a).await?;
    assert_eq!(db.get_agent(A).await?, a);
    let mut link = edge(33, B, A, Some(FIRST));
    db.create_edge(&link).await?;
    assert_eq!(
        db.get_edge(link.id).await?.handoff_format,
        HandoffFormat::FullText
    );
    link.handoff_format = HandoffFormat::StructuredBrief;
    db.update_edge(&link).await?;
    assert_eq!(db.get_edge(link.id).await?, link);
    db.create_chat(&chat(A)).await?;
    let msg = message(100, A, MessageOrigin::Direct);
    db.insert_message(&msg).await?;
    let mut entry = ProjectMemoryEntry {
        id: ProjectMemoryId(A.0),
        workspace_id: FIRST,
        kind: MemoryKind::Decision,
        title: "Database".into(),
        content: "SQLite".into(),
        source_message_id: Some(msg.id),
        created_at: NOW,
        updated_at: NOW,
    };
    for invalid in [
        "  ".into(),
        "a\nb".into(),
        "x".repeat(4097),
        "access_token = placeholder".into(),
    ] {
        assert!(db
            .save_project_memory(&ProjectMemoryEntry {
                content: invalid,
                ..entry.clone()
            })
            .await
            .is_err());
    }
    assert!(db
        .save_project_memory(&ProjectMemoryEntry {
            workspace_id: SECOND,
            ..entry.clone()
        })
        .await
        .is_err());
    db.save_project_memory(&entry).await?;
    entry.kind = MemoryKind::Stack;
    entry.content.push_str(" WAL");
    db.save_project_memory(&entry).await?;
    assert_eq!(db.list_project_memory(FIRST).await?, [entry.clone()]);
    db.delete_message(msg.id).await?;
    entry.source_message_id = None;
    assert_eq!(db.list_project_memory(FIRST).await?, [entry.clone()]);
    db.delete_project_memory(entry.id).await?;
    assert!(db.list_project_memory(FIRST).await?.is_empty());
    db.save_project_memory(&entry).await?;
    db.delete_workspace(FIRST).await?;
    assert!(db.list_project_memory(FIRST).await?.is_empty());
    Ok(())
}

#[test]
fn older_agent_and_edge_json_keep_immediate_full_text_defaults() -> AppResult<()> {
    let decode_error = |e: serde_json::Error| AppError::Storage(e.to_string());
    let a = agent(A, FIRST, ProviderKind::ChatGpt);
    let link = edge(99, A, B, Some(FIRST));
    let mut legacy = serde_json::to_value(&a).map_err(decode_error)?;
    let mut legacy_link = serde_json::to_value(&link).map_err(decode_error)?;
    for (json, key) in [
        (&mut legacy, "fan_in_policy"),
        (&mut legacy_link, "handoff_format"),
    ] {
        assert!(json
            .as_object_mut()
            .and_then(|obj| obj.remove(key))
            .is_some());
    }
    assert_eq!(
        serde_json::from_value::<AgentConfig>(legacy).map_err(decode_error)?,
        a
    );
    assert_eq!(
        serde_json::from_value::<AgentEdge>(legacy_link).map_err(decode_error)?,
        link
    );
    Ok(())
}

#[tokio::test]
async fn execution_guardrails_v19_and_old_settings() -> AppResult<()> {
    use storage::ApiServiceRepository;
    let db = memory().await?;
    let version: i64 = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE description='execution guardrails' AND success",
    )
    .fetch_one(db.pool())
    .await
    .map_err(|_| AppError::Storage("migration".into()))?;
    assert_eq!(version, 19);
    projects(&db).await?;
    let mut a = db.get_agent(A).await?;
    assert!(a.verification_gate.is_none());
    a.verification_gate = Some(VerificationGateConfig {
        max_retries: 2,
        rule: VerificationRule::RequiredSections(vec!["Зміст".into()]),
    });
    db.update_agent(&a).await?;
    assert_eq!(db.get_agent(A).await?, a);
    if let Some(g) = a.verification_gate.as_mut() {
        g.max_retries = 3;
    }
    assert!(db.update_agent(&a).await.is_err());
    let mut settings: AppSettings = serde_json::from_str(r#"{"global_instructions":"compat"}"#)
        .map_err(|_| AppError::Storage("old settings".into()))?;
    assert_eq!(settings.api_budget, ApiBudgetSettings::default());
    assert!(settings.utility_model.is_none());
    let service = ApiServiceId(Uuid::now_v7());
    settings.utility_model = Some(UtilityModelConfig {
        service_id: service,
        model: ModelId("small".into()),
    });
    settings.api_budget = ApiBudgetSettings {
        daily_warn_cents: Some(9),
        daily_limit_cents: Some(10),
        chat_limit_cents: Some(3),
    };
    db.save_settings(&settings).await?;
    assert!(db.load_settings().await? == settings);
    settings.api_budget.daily_warn_cents = Some(11);
    assert!(db.save_settings(&settings).await.is_err());
    let receipt = ApiUsage {
        cost_nanos: 123,
        ..ApiUsage::unreported()
    };
    db.record_compaction_usage(chat(A).id, 10, service, receipt)
        .await?;
    db.record_compaction_usage(chat(B).id, 11, service, receipt)
        .await?;
    assert_eq!(db.api_spend_since(10).await?, 246);
    assert_eq!(db.api_spend_since(11).await?, 123);
    assert_eq!(db.api_chat_spend(chat(A).id).await?, 123);
    Ok(())
}
