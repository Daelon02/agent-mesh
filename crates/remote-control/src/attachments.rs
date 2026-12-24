//! Authenticated, bounded multipart uploads and lazy attachment reads.
use super::api::{status, Host, Reply};
use axum::{
    extract::{Multipart, Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use core_domain::{validate_attachments, ChatId, MessageId, MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::json;
use tokio_util::sync::CancellationToken;

const MAX_PROMPT: usize = 1024 * 1024;
pub(super) const MAX_UPLOAD: usize = MAX_ATTACHMENT_BYTES + MAX_PROMPT + 32 * 1024;
const BAD_FILE: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const TOO_LARGE: StatusCode = StatusCode::PAYLOAD_TOO_LARGE;

#[derive(Default)]
struct Submission {
    prompt: Option<String>,
    files: Vec<(String, Vec<u8>)>,
}

async fn collect(mut body: Multipart) -> Result<Submission, StatusCode> {
    let mut submission = Submission::default();
    let mut remaining = MAX_ATTACHMENT_BYTES;
    while let Some(mut field) = body.next_field().await.map_err(|e| e.status())? {
        let name = match field.name() {
            Some("prompt") if submission.prompt.is_none() && field.file_name().is_none() => None,
            Some("file") if submission.files.len() < MAX_ATTACHMENTS => {
                let name = field.file_name().ok_or(BAD_FILE)?;
                if name.len() > 255
                    || name.trim_matches([' ', '.']).is_empty()
                    || name.contains(['/', '\\', ':'])
                    || name.chars().any(|c| {
                        c.is_control()
                            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                    })
                {
                    return Err(BAD_FILE);
                }
                Some(name.to_owned())
            }
            Some("file") => return Err(TOO_LARGE),
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        let limit = if name.is_some() {
            remaining
        } else {
            MAX_PROMPT
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = field.chunk().await.map_err(|e| e.status())? {
            if bytes.len() + chunk.len() > limit {
                return Err(TOO_LARGE);
            }
            bytes.extend_from_slice(&chunk);
        }
        if let Some(name) = name {
            if bytes.is_empty() {
                return Err(BAD_FILE);
            }
            remaining -= bytes.len();
            submission.files.push((name, bytes));
        } else {
            submission.prompt =
                Some(String::from_utf8(bytes).map_err(|_| StatusCode::BAD_REQUEST)?);
        }
    }
    Ok(submission)
}

pub(super) async fn send(
    State(server): Host,
    Path(chat): Path<ChatId>,
    Extension(epoch): Extension<CancellationToken>,
    body: Multipart,
) -> Reply {
    let (prompt, files) = upload(&server, chat, epoch, body).await?;
    if files.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let run = server
        .engine
        .send_remote_message(chat, prompt, files)
        .await
        .map_err(status)?;
    Ok(Json(json!({"run_id":run})))
}

pub(super) async fn upload(
    server: &super::Server,
    chat: ChatId,
    epoch: CancellationToken,
    body: Multipart,
) -> Result<(String, Vec<core_domain::Attachment>), StatusCode> {
    let permit = server
        .uploads
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    server.engine.get_chat(chat).await.map_err(status)?;
    let submission = tokio::select! {
        _ = epoch.cancelled()=>return Err(StatusCode::UNAUTHORIZED),
        result = tokio::time::timeout(std::time::Duration::from_secs(120),collect(body)) =>
            result.map_err(|_|StatusCode::REQUEST_TIMEOUT)??,
    };
    let files = tokio::task::spawn_blocking(move || {
        // Keep the permit through decoding even if the HTTP client disappears.
        let _permit = permit;
        let mut files = Vec::new();
        for (name, bytes) in submission.files {
            let file = attachment_codec::attachment(name, bytes).map_err(|_| BAD_FILE)?;
            files.push(file);
            validate_attachments(&files).map_err(|_| TOO_LARGE)?;
        }
        Ok::<_, StatusCode>(files)
    })
    .await
    .map_err(|_| BAD_FILE)??;
    if epoch.is_cancelled() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok((submission.prompt.unwrap_or_default(), files))
}

pub(super) async fn read(
    State(server): Host,
    Path((message, ordinal, kind)): Path<(MessageId, u32, String)>,
) -> Result<Response, StatusCode> {
    let engine = &server.engine;
    let meta = engine
        .attachment_preview(message, ordinal)
        .await
        .map_err(status)?;
    let missing = StatusCode::NOT_FOUND;
    match kind.as_str() {
        "download" => {
            let bytes = engine
                .attachment_bytes(message, ordinal)
                .await
                .map_err(status)?
                .ok_or(missing)?;
            let encoded = utf8_percent_encode(&meta.name, NON_ALPHANUMERIC);
            let disposition =
                HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}"))
                    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            let mut response = bytes.into_response();
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, disposition);
            Ok(response)
        }
        "preview" if meta.thumbnail.is_none() => {
            let text = engine
                .attachment_text(message, ordinal)
                .await
                .map_err(status)?
                .ok_or(missing)?;
            Ok(text.into_response())
        }
        "preview" | "thumbnail" => {
            let thumbnail = meta.thumbnail.ok_or(missing)?;
            if kind == "preview" {
                if let Some(bytes) = engine
                    .attachment_image(message, ordinal)
                    .await
                    .map_err(status)?
                {
                    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                        "image/png"
                    } else if bytes.starts_with(&[255, 216, 255]) {
                        "image/jpeg"
                    } else {
                        return Err(missing);
                    };
                    return Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response());
                }
            }
            let png =
                tokio::task::spawn_blocking(move || attachment_codec::thumbnail_png(&thumbnail))
                    .await
                    .map_err(|_| missing)?
                    .map_err(|_| missing)?;
            Ok(([(header::CONTENT_TYPE, "image/png")], png).into_response())
        }
        _ => Err(missing),
    }
}
