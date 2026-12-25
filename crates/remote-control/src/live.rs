use super::{api, DeviceScope, Server};
use axum::http::{header, HeaderMap};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::Response,
    Extension,
};
use orchestrator::{Entity, OrchestratorEvent as Event};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tokio::sync::broadcast::{error::RecvError, Receiver};
use tokio_util::sync::CancellationToken;

fn entity(e: Entity) -> Value {
    match e {
        Entity::Workspace(id) => json!({"workspace_id":id}),
        Entity::Agent(id) => json!({"agent_id":id}),
        Entity::Chat(id) => json!({"chat_id":id}),
        Entity::Edge(id) => json!({"edge_id":id}),
    }
}
fn wire(event: Event, scope: &DeviceScope) -> Value {
    match event {
        Event::Created(e) => json!({"type":"Created","entity":entity(e)}),
        Event::DraftChanged { chat_id, revision } => {
            json!({"type":"DraftChanged","chat_id":chat_id,"revision":revision})
        }
        Event::Updated(e) => json!({"type":"Updated","entity":entity(e)}),
        Event::Deleted(e) => json!({"type":"Deleted","entity":entity(e)}),
        Event::MessageDelta {
            chat_id,
            run_id,
            text,
        } => json!({"type":"MessageDelta","chat_id":chat_id,"run_id":run_id,"text":text.as_ref()}),
        Event::MessageCommitted { run_id, message } => {
            json!({"type":"MessageCommitted","run_id":run_id,"chat_id":message.chat_id,"message":api::message(&message,scope)})
        }
        Event::RunStateChanged {
            agent_id,
            chat_id,
            run_id,
            state,
        } => {
            json!({"type":"RunStateChanged","agent_id":agent_id,"chat_id":chat_id,"run_id":run_id,"state":api::run_state(&state)})
        }
        Event::RunProgress {
            chat_id,
            run_id,
            stage,
        } => json!({"type":"RunProgress","chat_id":chat_id,"run_id":run_id,"stage":stage}),
        Event::PendingApprovalCreated { approval } => {
            json!({"type":"PendingApprovalCreated","approval":api::approval(&approval)})
        }
        Event::PendingApprovalResolved { approval, decision } => {
            json!({"type":"PendingApprovalResolved","approval":api::approval(&approval),"decision":format!("{decision:?}")})
        }
        Event::ModelsUpdated { agent_id, .. } => {
            json!({"type":"ModelsUpdated","agent_id":agent_id})
        }
        _ => json!({"type":"Resync"}),
    }
}
// Cache only the current stream. Catalog changes invalidate the lookup.
#[derive(Default)]
struct Visibility(Option<(core_domain::ChatId, bool)>);
impl Visibility {
    async fn allows(&mut self, e: &Event, scope: &DeviceScope, s: &Server) -> bool {
        if *scope == DeviceScope::FullAccess {
            return true;
        }
        if let Event::PendingApprovalCreated { approval }
        | Event::PendingApprovalResolved { approval, .. } = e
        {
            return *scope == DeviceScope::ApprovalsOnly
                || (scope.agent(s, approval.source_agent_id).await
                    && scope.agent(s, approval.target_agent_id).await);
        }
        if *scope == DeviceScope::ApprovalsOnly {
            return false;
        }
        match e {
            Event::MessageDelta { chat_id, .. }
            | Event::RunProgress { chat_id, .. }
            | Event::RunStateChanged { chat_id, .. }
            | Event::DraftChanged { chat_id, .. } => {
                if let Some((id, allowed)) = self.0 {
                    if id == *chat_id {
                        return allowed;
                    }
                }
                let ok = scope.chat(s, *chat_id).await;
                self.0 = Some((*chat_id, ok));
                ok
            }
            Event::MessageCommitted { message, .. } => scope.chat(s, message.chat_id).await,
            Event::ModelsUpdated { agent_id, .. } | Event::ChatsImported { agent_id, .. } => {
                scope.agent(s, *agent_id).await
            }
            Event::Created(entity) | Event::Updated(entity) | Event::Deleted(entity) => {
                self.0 = None;
                match entity {
                    Entity::Workspace(id) => scope.allows(*id),
                    Entity::Agent(id) => scope.agent(s, *id).await,
                    Entity::Chat(id) => scope.chat(s, *id).await,
                    Entity::Edge(id) => scope.edge(s, *id).await,
                }
            }
            _ => false,
        }
    }
}
struct Client(Arc<Server>);
impl Drop for Client {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) async fn upgrade(
    State(s): State<Arc<Server>>,
    Extension(epoch): Extension<CancellationToken>,
    Extension(scope): Extension<DeviceScope>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let events = s.engine.subscribe();
    let ws = if let Some(protocol) = h
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .and_then(|v| v.to_str().ok())
        .filter(|p| p.starts_with("mesh.") && p.len() == 48)
    {
        ws.protocols([protocol.to_owned()])
    } else {
        ws
    };
    ws.max_message_size(4096)
        .max_frame_size(4096)
        .on_upgrade(move |mut socket| async move {
            s.clients.fetch_add(1, Ordering::Relaxed);
            let _client = Client(s);
            tokio::select! {biased;
                _=epoch.cancelled()=>{},
                _=pump(&mut socket,events,&scope,&_client.0)=>{},
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(300),
                socket.send(Message::Close(None)),
            )
            .await;
        })
}
async fn pump(
    socket: &mut WebSocket,
    mut events: Receiver<Event>,
    scope: &DeviceScope,
    s: &Server,
) {
    let mut visible = Visibility::default();
    let delay = Duration::from_secs(20);
    let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + delay, delay);
    let mut waiting = false;
    loop {
        let frame = tokio::select! {
            _=timer.tick()=>{
                if waiting{return}
                waiting=true;
                Message::Ping(Default::default())
            }
            incoming=socket.recv()=>match incoming {
                Some(Ok(Message::Pong(_)))=>{waiting=false;continue},
                Some(Ok(Message::Ping(_)))=>continue,
                _=>return,
            },
            event=events.recv()=>{
                let data=match event{
                    Ok(e)=>{
                        if !visible.allows(&e,scope,s).await{continue}
                        wire(e,scope)
                    },
                    Err(RecvError::Lagged(_))=>{visible.0=None;json!({"type":"Resync"})},
                    Err(RecvError::Closed)=>return,
                };
                Message::Text(data.to_string().into())
            },
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(10), socket.send(frame)).await,
            Ok(Ok(()))
        ) {
            return;
        }
    }
}
