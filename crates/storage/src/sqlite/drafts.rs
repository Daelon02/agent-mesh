use super::db;
use core_domain::{
    validate_attachments, AppError, AppResult, Attachment, AttachmentBody, AttachmentPreview,
    ChatDraft, ChatId,
};
use sqlx::{Row, SqlitePool};

// Leave enough room for whitespace and the longer tooltip without fetching
// full prompts for every unopened chat in the directory.
const EXCERPT_CHARS: i64 = 128;
const LEADING_SPACE: &str = " \t\r\n\u{b}\u{c}\u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}";

pub(super) async fn previews(pool: &SqlitePool) -> AppResult<Vec<(ChatId, String)>> {
    sqlx::query(
        "SELECT d.chat_id, substr(coalesce(nullif(ltrim(d.content, ?), ''), a.name, ''), 1, ?) AS excerpt
         FROM chat_drafts d LEFT JOIN draft_attachments a
           ON a.chat_id = d.chat_id AND a.ordinal = 0",
    )
    .bind(LEADING_SPACE)
    .bind(EXCERPT_CHARS)
    .try_map(|row| Ok((ChatId(super::codec::id(&row, "chat_id")?), row.try_get("excerpt")?)))
    .fetch_all(pool)
    .await
    .map_err(db)
}

pub(super) async fn save(
    pool: &SqlitePool,
    chat: ChatId,
    text: &str,
    files: Option<&[Attachment]>,
) -> AppResult<()> {
    if let Some(files) = files {
        validate_attachments(files)?;
    }
    let id = chat.to_string();
    let mut tx = pool.begin().await.map_err(db)?;
    // A delayed autosave after chat deletion must not resurrect its draft.
    let result = sqlx::query(
        "INSERT INTO chat_drafts(chat_id, content) SELECT id, ? FROM chats WHERE id = ?
         ON CONFLICT(chat_id) DO UPDATE SET content = excluded.content",
    )
    .bind(text)
    .bind(&id)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    if result.rows_affected() == 0 {
        return Ok(());
    }
    if let Some(files) = files {
        sqlx::query("DELETE FROM draft_attachments WHERE chat_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        for (index, file) in files.iter().enumerate() {
            sqlx::query(
                "INSERT INTO draft_attachments
                    (chat_id, ordinal, name, size, thumbnail, extracted_text, image_bytes, original_bytes)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(index as i64)
            .bind(&file.preview.name)
            .bind(file.preview.size)
            .bind(file.preview.thumbnail.as_deref())
            .bind(file.body.text())
            .bind(file.body.image().map(AsRef::as_ref))
            .bind(file.body.original())
            .execute(&mut *tx).await.map_err(db)?;
        }
    }
    if text.is_empty() {
        sqlx::query(
            "DELETE FROM chat_drafts WHERE chat_id = ?
                     AND NOT EXISTS (SELECT 1 FROM draft_attachments WHERE chat_id = ?)",
        )
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    tx.commit().await.map_err(db)
}

pub(super) async fn load(pool: &SqlitePool, chat: ChatId) -> AppResult<ChatDraft> {
    let id = chat.to_string();
    let mut tx = pool.begin().await.map_err(db)?;
    let text: Option<String> =
        sqlx::query_scalar("SELECT content FROM chat_drafts WHERE chat_id = ?")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
    let Some(text) = text else {
        tx.commit().await.map_err(db)?;
        return Ok(ChatDraft::default());
    };
    let rows = sqlx::query_as::<_, FileRow>(
        "SELECT name, size, thumbnail, extracted_text, image_bytes, original_bytes
         FROM draft_attachments WHERE chat_id = ? ORDER BY ordinal",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    restore(text, rows)
}

// Fetch only one turn, even in a very long chat. The prompt and its files
// come from a single snapshot and never replace an unsent composer draft.
pub(super) async fn replay(pool: &SqlitePool, chat: ChatId) -> AppResult<Option<ChatDraft>> {
    let mut tx = pool.begin().await.map_err(db)?;
    let input:Option<(String,String)>=sqlx::query_as("SELECT id,content FROM messages WHERE chat_id=? AND role='User' ORDER BY created_at DESC,id DESC LIMIT 1").bind(chat.to_string()).fetch_optional(&mut *tx).await.map_err(db)?;
    let Some((id, text)) = input else {
        return Ok(None);
    };
    let rows = sqlx::query_as::<_, FileRow>(
        "SELECT a.name,a.size,a.thumbnail,f.extracted_text,i.image_bytes,f.original_bytes
  FROM message_attachments a LEFT JOIN attachment_files f USING(message_id,ordinal)
  LEFT JOIN attachment_images i USING(message_id,ordinal)
  WHERE a.message_id=? ORDER BY a.ordinal",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    restore(text, rows).map(Some)
}
type FileRow = (
    String,
    u32,
    Option<Vec<u8>>,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
);
fn restore(text: String, rows: Vec<FileRow>) -> AppResult<ChatDraft> {
    let mut draft = ChatDraft {
        text,
        files: Vec::with_capacity(rows.len()),
    };
    for (name, size, thumbnail, text, image, original) in rows {
        let body = match (text, image, original) {
            (Some(text), None, None) => AttachmentBody::Text(text.into()),
            (Some(text), None, Some(original)) => AttachmentBody::Document {
                text: text.into(),
                original: original.into(),
            },
            (None, Some(png), Some(original)) => AttachmentBody::ConvertedImage {
                png: png.into(),
                original: original.into(),
            },
            (None, Some(bytes), None) if bytes.starts_with(&[255, 216, 255]) => {
                AttachmentBody::Jpeg(bytes.into())
            }
            (None, Some(bytes), None) => AttachmentBody::Png(bytes.into()),
            _ => {
                return Err(AppError::Storage(
                    "Missing or invalid saved attachment".into(),
                ))
            }
        };
        draft.files.push(Attachment {
            preview: AttachmentPreview {
                name,
                size,
                thumbnail: thumbnail.map(Into::into),
            },
            body,
        });
    }
    validate_attachments(&draft.files)?;
    Ok(draft)
}
