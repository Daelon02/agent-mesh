use super::Server;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use core_domain::*;
use orchestrator::{GraphScope, PendingApproval};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) type Host = State<Arc<Server>>;
pub(super) type Reply = Result<Json<Value>, StatusCode>;

pub(super) fn status(e: AppError) -> StatusCode {
    match e {
        AppError::DraftConflict => StatusCode::PRECONDITION_FAILED,
        AppError::NotFound(_) => StatusCode::NOT_FOUND,
        AppError::Validation(_) | AppError::Graph(_) | AppError::Cancelled => StatusCode::CONFLICT,
        AppError::Auth(_) | AppError::Provider(_) => StatusCode::BAD_GATEWAY,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}
pub(super) fn approval(p: &PendingApproval) -> Value {
    json!({
        "source_message_id": p.source_message_id, "edge_id": p.edge_id,
        "source_chat_id": p.source_chat_id, "source_agent_id": p.source_agent_id,
        "target_agent_id": p.target_agent_id, "hop": p.hop
    })
}

// Do not relay local failures with details about the provider environment.
pub(super) fn run_state(state: &RunState) -> Value {
    match state {
        RunState::Failed { .. } => json!("Failed"),
        _ => json!(state),
    }
}

pub(super) async fn snapshot(State(server): Host) -> Reply {
    let e = &server.engine;
    let graph = e
        .graph_snapshot(GraphScope::AllProjects)
        .await
        .map_err(status)?;
    // Explicit allowlist: no account keys, local paths, instructions or thread credentials.
    let mut agents = Vec::new();
    for node in graph.nodes {
        let a = node.agent;
        let models = e.load_cached_models(a.id).await.map_err(status)?;
        agents.push(json!({
            "id": a.id, "workspace_id": a.workspace_id, "name": a.name,
            "provider_kind": a.provider_kind, "selected_model": a.selected_model,
            "state": run_state(&node.state), "models": models
        }));
    }
    let chats = e
        .chat_directory()
        .await
        .map_err(status)?
        .into_iter()
        .map(|(c, p)| {
            json!({
                "id": c.id, "agent_id": c.agent_id, "title": c.title,
                "created_at": c.created_at, "model": p.model, "pinned": p.pinned
            })
        })
        .collect::<Vec<_>>();
    let runs = graph
        .runs
        .iter()
        .map(|r| {
            json!({
                "run_id": r.run_id, "chat_id": r.chat_id, "incoming": r.incoming, "queued": r.queued
            })
        })
        .collect::<Vec<_>>();
    let pending = graph
        .pending_approvals
        .iter()
        .map(|p| {
            let mut item = approval(p);
            item["preview"] = json!(graph
                .approval_previews
                .get(&p.source_message_id)
                .map(|s| s.chars().take(160).collect::<String>()));
            item
        })
        .collect::<Vec<_>>();
    let edges = graph
        .edges
        .iter()
        .map(|edge| {
            json!({
                "id": edge.id, "workspace_id": edge.workspace_id, "mode": edge.mode,
                "source_agent_id": edge.source_agent_id, "target_agent_id": edge.target_agent_id
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({
        "workspaces": graph.workspaces, "agents": agents, "chats": chats,
        "runs": runs, "pending_approvals": pending, "edges": edges
    })))
}

pub(super) fn message(m: &ChatMessage) -> Value {
    let mut value = json!(m);
    if let MessageOrigin::Forwarded {
        source_message_id,
        source_edge_id,
    } = m.origin
    {
        value["source_message_id"] = json!(source_message_id);
        value["source_edge_id"] = json!(source_edge_id);
    }
    value
}
pub(super) async fn messages(State(s): Host, Path(id): Path<ChatId>) -> Reply {
    let history = s.engine.list_messages(id).await.map_err(status)?;
    let mut files = std::collections::HashMap::<MessageId, Vec<Value>>::new();
    for f in s.engine.attachment_index(id).await.map_err(status)? {
        files.entry(f.message).or_default().push(json!({
            "ordinal":f.ordinal, "name":f.name, "size":f.size, "image":f.is_image
        }));
    }
    let items = history
        .iter()
        .map(|m| {
            let mut item = message(m);
            item["attachments"] = Value::Array(files.remove(&m.id).unwrap_or_default());
            item
        })
        .collect();
    Ok(Json(Value::Array(items)))
}

#[derive(Deserialize)]
pub(super) struct NewChat {
    agent_id: AgentId,
    title: Option<String>,
}
pub(super) async fn create(State(s): Host, Json(input): Json<NewChat>) -> Reply {
    let c = s
        .engine
        .create_chat(input.agent_id, input.title.as_deref().unwrap_or("New chat"))
        .await
        .map_err(status)?;
    Ok(Json(
        json!({"id":c.id,"agent_id":c.agent_id,"title":c.title}),
    ))
}
#[derive(Deserialize)]
pub(super) struct Prompt {
    prompt: String,
}
pub(super) async fn send(
    State(s): Host,
    Path(id): Path<ChatId>,
    Json(input): Json<Prompt>,
) -> Reply {
    let run = s
        .engine
        .send_remote_message(id, input.prompt, Vec::new())
        .await
        .map_err(status)?;
    Ok(Json(json!({"run_id":run})))
}
pub(super) async fn cancel(State(s): Host, Path(id): Path<ChatId>) -> Reply {
    s.engine.cancel_run(id).await.map_err(status)?;
    Ok(Json(json!({})))
}
#[derive(Deserialize)]
pub(super) struct Model {
    #[serde(alias = "model_id")]
    model: Option<ModelId>,
}
pub(super) async fn model(
    State(s): Host,
    Path(id): Path<ChatId>,
    Json(input): Json<Model>,
) -> Reply {
    if let Some(model) = &input.model {
        let chat = s.engine.get_chat(id).await.map_err(status)?;
        if !s
            .engine
            .load_cached_models(chat.agent_id)
            .await
            .map_err(status)?
            .iter()
            .any(|m| m.model_id == *model)
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
    }
    s.engine
        .change_chat(id, ChatChange::Model(input.model))
        .await
        .map_err(status)?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub(super) struct Delivery {
    source_message_id: MessageId,
    edge_id: EdgeId,
    target_chat_id: Option<ChatId>,
}
pub(super) async fn approve(State(s): Host, Json(d): Json<Delivery>) -> Reply {
    let run = s
        .engine
        .approve_forwarding(d.source_message_id, d.edge_id, d.target_chat_id)
        .await
        .map_err(status)?;
    Ok(Json(json!({"run_id":run})))
}
pub(super) async fn reject(State(s): Host, Json(d): Json<Delivery>) -> Reply {
    s.engine
        .reject_forwarding(d.source_message_id, d.edge_id)
        .await
        .map_err(status)?;
    Ok(Json(json!({})))
}
pub(super) async fn forward(State(s): Host, Json(d): Json<Delivery>) -> Reply {
    let run = s
        .engine
        .forward_message(d.source_message_id, d.edge_id, d.target_chat_id)
        .await
        .map_err(status)?;
    Ok(Json(json!({"run_id":run})))
}
