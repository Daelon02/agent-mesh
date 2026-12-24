//! Draft endpoints always require a paired session. Socket events carry no content.
use super::{
    api::{status, Host, Reply},
    attachments,
};
use axum::{
    extract::{Multipart, Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use core_domain::ChatId;
use orchestrator::{DraftKey, DraftVersion};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

// A trusted browser can outlive the in-memory revision counters.
pub(super) struct CurrentInstance;
impl axum::extract::FromRequestParts<std::sync::Arc<super::Server>> for CurrentInstance {
    type Rejection = StatusCode;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        server: &std::sync::Arc<super::Server>,
    ) -> Result<Self, StatusCode> {
        if parts
            .headers
            .get("x-mesh-instance")
            .is_some_and(|value| value == server.instance.as_str())
        {
            Ok(Self)
        } else {
            Err(StatusCode::PRECONDITION_FAILED)
        }
    }
}

fn saved(v: DraftVersion) -> Reply {
    Ok(Json(json!({"revision":v.revision,"files_version":v.files})))
}

pub(super) async fn read(State(s): Host, Path(chat): Path<ChatId>) -> Reply {
    let (v, draft) = s.engine.draft_snapshot(chat).await.map_err(status)?;
    let files=draft.files.iter().enumerate().map(|(ordinal,f)|json!({
        "ordinal":ordinal,"name":f.preview.name,"size":f.preview.size,"image":f.body.image().is_some()
    })).collect::<Vec<_>>();
    Ok(Json(
        json!({"revision":v.revision,"files_version":v.files,"instance":s.instance,"text":draft.text,"attachments":files}),
    ))
}

pub(super) async fn file(
    State(s): Host,
    Path((chat, files, index, kind)): Path<(ChatId, u64, usize, String)>,
) -> Result<Response, StatusCode> {
    let (v, draft) = s.engine.draft_snapshot(chat).await.map_err(status)?;
    if v.files != files {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    let body = &draft.files.get(index).ok_or(StatusCode::NOT_FOUND)?.body;
    if kind == "preview" {
        if let Some(text) = body.text() {
            return Ok(text.to_owned().into_response());
        }
    } else if kind == "original" {
        let bytes = body
            .original()
            .or_else(|| body.image().map(AsRef::as_ref))
            .or_else(|| body.text().map(str::as_bytes))
            .ok_or(StatusCode::NOT_FOUND)?;
        return Ok((
            [(header::CONTENT_DISPOSITION, "attachment")],
            bytes.to_vec(),
        )
            .into_response());
    }
    Err(StatusCode::NOT_FOUND)
}

#[derive(Deserialize)]
pub(super) struct Edit {
    text: String,
}

pub(super) async fn text(
    State(s): Host,
    _: CurrentInstance,
    Path((chat, rev)): Path<(ChatId, u64)>,
    Json(edit): Json<Edit>,
) -> Reply {
    saved(
        s.engine
            .update_draft(DraftKey::at(chat, rev), &edit.text, None)
            .await
            .map_err(status)?,
    )
}

pub(super) async fn replace(
    State(s): Host,
    _: CurrentInstance,
    Path((chat, rev)): Path<(ChatId, u64)>,
    Extension(epoch): Extension<CancellationToken>,
    body: Multipart,
) -> Reply {
    let (prompt, files) = attachments::upload(&s, chat, epoch, body).await?;
    saved(
        s.engine
            .update_draft(
                DraftKey::at(chat, rev),
                &prompt.replace("\r\n", "\n"),
                Some(&files),
            )
            .await
            .map_err(status)?,
    )
}

pub(super) async fn send(
    State(s): Host,
    _: CurrentInstance,
    Path((chat, rev)): Path<(ChatId, u64)>,
) -> Reply {
    let (v, draft) = s.engine.draft_snapshot(chat).await.map_err(status)?;
    if v.revision != rev {
        return Err(StatusCode::PRECONDITION_FAILED);
    }
    let run = s
        .engine
        .send_with_attachments(DraftKey::at(chat, rev), &draft.text, draft.files)
        .await
        .map_err(status)?;
    Ok(Json(
        json!({"run_id":run,"revision":rev+1,"files_version":rev+1}),
    ))
}
