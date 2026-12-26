use core_domain::*;
use std::{io::Write, path::PathBuf};
use storage::{
    history::{Archive, Source},
    MeshRepository, SqliteRepository,
};
use uuid::Uuid;

const GPT: &str = r#"[{"title":"Branch","conversation_id":"source","current_node":"picked","mapping":{
    "u":{"message":{"author":{"role":"user"},"create_time":100,"content":{"parts":["Hello",{"asset_pointer":"excluded"}]}}},
    "alt":{"parent":"u","message":{"author":{"role":"assistant"},"content":{"parts":["unused"]}}},
    "private":{"parent":"u","message":{"author":{"role":"assistant"},"content":{"content_type":"thoughts","parts":["excluded"]}}},
    "picked":{"parent":"private","message":{"author":{"role":"assistant"},"create_time":101,"content":{"parts":["Вітаю"]}}}
}}]"#;
const CLAUDE: &str = r#"[{"uuid":"c","name":"Thread","cwd":"E:/practice/Website","chat_messages":[
    {"sender":"human","text":"Question","created_at":"2026-03-01T13:00:00.500Z"},
    {"sender":"assistant","text":"ignore duplicate","content":[{"type":"thinking","text":"excluded"},{"type":"text","text":"Answer"}]},
    {"sender":"assistant","text":"tool","content":[{"type":"tool_use"}]}
]}]"#;

#[tokio::test]
async fn zip_selects_only_active_branch_and_deduplicates_parts(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("export.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&path)?);
    for (name, content) in [
        ("data/conversations-001.json", GPT),
        ("conversations-002.json", GPT),
        ("other.json", "invalid"),
    ] {
        zip.start_file(
            name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )?;
        zip.write_all(content.as_bytes())?;
    }
    drop(zip.finish()?);
    let a = Archive::from_files(Source::ChatGpt, vec![path]).await?;
    assert_eq!((a.chats.len(), a.skipped), (1, 1));
    let m = &a.chats[0].entries;
    assert_eq!(m.len(), 2);
    assert_eq!(
        (&*m[0].text, &*m[1].text, m[1].timestamp),
        ("Hello", "Вітаю", Some(101000))
    );
    Ok(())
}

#[tokio::test]
async fn claude_text_blocks_and_bad_files_are_isolated() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("conversations.json");
    std::fs::write(&path, CLAUDE)?;
    let a = Archive::from_files(Source::Claude, vec![path.clone()]).await?;
    assert_eq!(a.chats[0].folder_hint.as_deref(), Some("Website"));
    assert_eq!(a.chats[0].entries.len(), 2);
    assert_eq!(a.chats[0].entries[1].text, "Answer");
    assert_eq!(a.chats[0].entries[0].timestamp, Some(1772370000500));
    assert!(Archive::from_files(Source::ChatGpt, vec![path.clone()])
        .await
        .is_err());
    std::fs::write(
        &path,
        GPT.replace("\"parent\":\"private\"", "\"parent\":\"picked\""),
    )?;
    assert!(Archive::from_files(Source::ChatGpt, vec![path.clone()])
        .await
        .is_err());
    std::fs::write(&path, "not valid JSON")?;
    assert!(Archive::from_files(Source::Claude, vec![path])
        .await
        .is_err());
    Ok(())
}

fn database_path(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("session.db")
}

#[tokio::test]
async fn antigravity_read_only_filters_other_steps() -> Result<(), Box<dyn std::error::Error>> {
    use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
    let dir = tempfile::tempdir()?;
    let db = database_path(&dir);
    let mut c = SqliteConnection::connect_with(
        &SqliteConnectOptions::new()
            .filename(&db)
            .create_if_missing(true),
    )
    .await?;
    sqlx::query("CREATE TABLE trajectory_meta(trajectory_id TEXT)")
        .execute(&mut c)
        .await?;
    sqlx::query("INSERT INTO trajectory_meta VALUES (?)")
        .bind("local")
        .execute(&mut c)
        .await?;
    sqlx::query("CREATE TABLE trajectory_metadata_blob(data BLOB)")
        .execute(&mut c)
        .await?;
    let uri = b"file:///E:/practice/Website%20redesign";
    let mut metadata = vec![58u8, u8::try_from(uri.len())?];
    metadata.extend_from_slice(uri);
    sqlx::query("INSERT INTO trajectory_metadata_blob VALUES (?)")
        .bind(metadata)
        .execute(&mut c)
        .await?;
    sqlx::query(
        "CREATE TABLE steps(idx INTEGER,step_type INTEGER,step_format INTEGER,step_payload BLOB)",
    )
    .execute(&mut c)
    .await?;
    for (idx, kind, payload) in [
        (1, 14, vec![8u8, 14, 154, 1, 4, 18, 2, 72, 105]),
        (2, 15, vec![8u8, 15, 162, 1, 4, 26, 2, 88, 88]),
        (3, 15, vec![8u8, 15, 162, 1, 4, 66, 2, 79, 75]),
    ] {
        sqlx::query("INSERT INTO steps VALUES (?,?,0,?)")
            .bind(idx)
            .bind(kind)
            .bind(payload)
            .execute(&mut c)
            .await?;
    }
    c.close().await?;
    let before = std::fs::read(&db)?;
    let a = Archive::from_files(Source::Antigravity, vec![db.clone()]).await?;
    assert_eq!(std::fs::read(&db)?, before);
    assert_eq!(a.chats[0].folder_hint.as_deref(), Some("Website redesign"));
    let messages = &a.chats[0].entries;
    assert_eq!(messages.len(), 2);
    assert_eq!((&*messages[0].text, &*messages[1].text), ("Hi", "OK"));
    Ok(())
}

#[tokio::test]
#[ignore = "Read local Antigravity conversations without importing or printing any content"]
async fn local_antigravity_preview() -> AppResult<()> {
    let a = Archive::local_antigravity().await?;
    let mut counts = std::collections::BTreeMap::new();
    for chat in &a.chats {
        *counts.entry(chat.origin).or_insert(0usize) += 1;
    }
    eprintln!("Sources: {counts:?}, skipped: {}", a.skipped);
    assert!(a
        .chats
        .iter()
        .any(|c| c.entries.iter().any(|m| m.role == MessageRole::Assistant)));
    Ok(())
}

#[tokio::test]
async fn batch_rollback_and_delete_allow_reimport() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("export.json");
    std::fs::write(&path, GPT)?;
    let a = Archive::from_files(Source::ChatGpt, vec![path.clone()]).await?;
    std::fs::write(&path, GPT.replace("source", "second"))?;
    let mut b = Archive::from_files(Source::ChatGpt, vec![path]).await?;
    b.chats[0].entries.clear();
    let repo = SqliteRepository::connect_and_migrate("sqlite::memory:").await?;
    let ws = WorkspaceId(Uuid::new_v4());
    let agent = AgentId(Uuid::new_v4());
    repo.create_workspace(&Workspace {
        id: ws,
        name: "test".into(),
        created_at: 1,
    })
    .await?;
    repo.create_agent(&AgentConfig {
        verification_gate: None,
        fan_in_policy: Default::default(),
        id: agent,
        workspace_id: ws,
        name: "GPT".into(),
        provider_kind: ProviderKind::ChatGpt,
        auth_mode: AuthMode::OAuth {
            account_key: "test".into(),
            session: SessionState::Ready,
        },
        selected_model: None,
        node_target: NodeTarget::Local,
        system_prompt: String::new(),
        canvas_x: 0.,
        canvas_y: 0.,
        created_at: 1,
    })
    .await?;
    let first = &a.chats[0];
    assert!(repo
        .import_chats(agent, &[first, &b.chats[0]], 10)
        .await
        .is_err());
    assert!(repo.list_chats(agent).await?.is_empty());
    for _ in 0..2 {
        let result = repo.import_chats(agent, &[first], 10).await?;
        assert_eq!(result.created.len(), 1);
        assert_eq!(repo.imported_message_count(result.opened).await?, 2);
        repo.delete_chat(result.opened).await?;
    }
    let saved = repo.import_chats(agent, &[first], 10).await?;
    repo.change_chat(saved.opened, &ChatChange::Group(ChatGroup::Ungrouped))
        .await?;
    std::fs::write(
        dir.path().join("enriched.json"),
        GPT.replace(
            r#""title":"Branch""#,
            r#""title":"Branch","project_name":"Website""#,
        ),
    )?;
    let enriched =
        Archive::from_files(Source::ChatGpt, vec![dir.path().join("enriched.json")]).await?;
    let imported = repo.import_chats(agent, &[&enriched.chats[0]], 20).await?;
    assert_eq!(imported.opened, saved.opened);
    assert!(imported.created.is_empty());
    let directory = repo.chat_directory().await?;
    assert_eq!(directory[0].1.folder_hint.as_deref(), Some("Website"));
    assert_eq!(directory[0].1.group, ChatGroup::Ungrouped);
    assert_eq!(repo.imported_message_count(saved.opened).await?, 2);
    Ok(())
}
