use super::{api, Server};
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
fn wire(event: Event) -> Value {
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
            json!({"type":"MessageCommitted","run_id":run_id,"chat_id":message.chat_id,"message":api::message(&message)})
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
struct Client(Arc<Server>);
impl Drop for Client {
    fn drop(&mut self) {
        self.0.clients.fetch_sub(1, Ordering::Relaxed);
    }
}

pub(super) async fn upgrade(
    State(s): State<Arc<Server>>,
    Extension(epoch): Extension<CancellationToken>,
    ws: WebSocketUpgrade,
) -> Response {
    let events = s.engine.subscribe();
    ws.max_message_size(4096)
        .max_frame_size(4096)
        .on_upgrade(move |mut socket| async move {
            s.clients.fetch_add(1, Ordering::Relaxed);
            let _client = Client(s);
            tokio::select! {biased;
                _=epoch.cancelled()=>{},
                _=pump(&mut socket,events)=>{},
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(300),
                socket.send(Message::Close(None)),
            )
            .await;
        })
}
async fn pump(socket: &mut WebSocket, mut events: Receiver<Event>) {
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
                    Ok(e)=>wire(e),
                    Err(RecvError::Lagged(_))=>json!({"type":"Resync"}),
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
