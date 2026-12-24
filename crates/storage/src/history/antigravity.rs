use super::*;
use futures_util::TryStreamExt;
use prost::Message;
use sqlx::{sqlite::SqliteConnectOptions, Connection, SqliteConnection};
use std::path::Path;

// Only decode display text and time in local format 0. All other protobuf
// fields (tool invocations, reasoning, environment and attachments) are skipped.
#[derive(Message)]
struct Step {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(message, optional, tag = "5")]
    meta: Option<Metadata>,
    #[prost(message, optional, tag = "19")]
    user: Option<User>,
    #[prost(message, optional, tag = "20")]
    reply: Option<Reply>,
}
#[derive(Message)]
struct Metadata {
    #[prost(message, optional, tag = "1")]
    time: Option<Timestamp>,
}
#[derive(Message)]
struct Timestamp {
    #[prost(int64, tag = "1")]
    seconds: i64,
    #[prost(int32, tag = "2")]
    nanos: i32,
}
#[derive(Message)]
struct User {
    #[prost(string, tag = "2")]
    text: String,
}
#[derive(Message)]
struct Reply {
    #[prost(string, tag = "1")]
    text: String,
    #[prost(string, tag = "8")]
    display: String,
}

#[derive(Message)]
struct WorkspaceHint {
    #[prost(message, repeated, tag = "1")]
    roots: Vec<Root>,
    #[prost(string, tag = "7")]
    active: String,
}
#[derive(Message)]
struct Root {
    #[prost(string, tag = "1")]
    uri: String,
}

impl Step {
    fn entry(self) -> Option<Entry> {
        let timestamp = self.meta.and_then(|m| m.time).and_then(|t| {
            t.seconds
                .checked_mul(1000)?
                .checked_add(i64::from(t.nanos) / 1_000_000)
        });
        match self.kind {
            14 => Entry::new(MessageRole::User, self.user?.text, timestamp),
            15 => {
                let r = self.reply?;
                Entry::new(
                    MessageRole::Assistant,
                    if r.display.trim().is_empty() {
                        r.text
                    } else {
                        r.display
                    },
                    timestamp,
                )
            }
            _ => None,
        }
    }
}

pub(super) async fn scan(root: PathBuf) -> AppResult<Archive> {
    let mut paths = Vec::new();
    for (folder, label) in [
        ("antigravity", "App"),
        ("antigravity-ide", "IDE"),
        ("antigravity-cli", "CLI"),
    ] {
        let mut dir = match tokio::fs::read_dir(root.join(folder).join("conversations")).await {
            Ok(dir) => dir,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        while let Some(file) = dir.next_entry().await? {
            let path = file.path();
            if file.file_type().await?.is_file() && path.extension().is_some_and(|x| x == "db") {
                paths.push((path, label));
            }
        }
    }
    read(paths).await
}

pub(super) async fn read(files: Vec<(PathBuf, &'static str)>) -> AppResult<Archive> {
    let mut archive = Archive::new(Source::Antigravity);
    for (path, label) in files {
        match conversation(&path).await {
            Ok((id, folder, entries)) => {
                archive.push(&id, "", label, folder.as_deref(), entries)?
            }
            Err(_) => archive.skipped += 1,
        }
    }
    archive.finish()
}

async fn conversation(path: &Path) -> AppResult<(String, Option<String>, Vec<Entry>)> {
    let invalid_db = |_| invalid("Unreadable Antigravity conversation.");
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(true)
        .pragma("trusted_schema", "OFF");
    let mut db = SqliteConnection::connect_with(&options)
        .await
        .map_err(invalid_db)?;
    let id: String = sqlx::query_scalar("SELECT trajectory_id FROM trajectory_meta LIMIT 1")
        .fetch_one(&mut db)
        .await
        .map_err(invalid_db)?;
    let folder = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT data FROM trajectory_metadata_blob WHERE length(data) <= ? LIMIT 1",
    )
    .bind(1024 * 1024)
    .fetch_optional(&mut db)
    .await
    .ok()
    .flatten()
    .and_then(|b| WorkspaceHint::decode(b.as_slice()).ok())
    .and_then(|hint| {
        hint.roots
            .into_iter()
            .map(|root| root.uri)
            .chain([hint.active])
            .find(|s| s.starts_with("file://"))
    });
    let mut rows = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT step_payload FROM steps
        WHERE step_format = 0 AND step_type IN (14,15) AND length(step_payload) BETWEEN 1 AND ?
        ORDER BY idx",
    )
    .bind(16 * 1024 * 1024)
    .fetch(&mut db);
    let mut entries = Vec::new();
    let mut total = 0;
    while let Some(bytes) = rows.try_next().await.map_err(invalid_db)? {
        if let Some(entry) = Step::decode(bytes.as_slice()).ok().and_then(Step::entry) {
            total += entry.text.len();
            if total > MAX_TEXT || entries.len() >= MAX_MESSAGES {
                return Err(invalid("Chat too large."));
            }
            entries.push(entry);
        }
    }
    Ok((id, folder, entries))
}
