//! The provider sees only the tool schema and an invocation capability. The
//! desktop keeps credentials, authorization and actual transports private.
use super::*;
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

pub const MAX_TOOL_ROUNDS: usize = 8;
#[derive(Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}
#[async_trait]
pub trait ToolHost: Send + Sync {
    fn tools(&self) -> Vec<ToolSpec>;
    async fn call(&self, name: &str, arguments: Value) -> AppResult<Value>;
}

struct Session {
    host: Arc<dyn ToolHost>,
    auth: String,
    calls: AtomicUsize,
    stop: CancellationToken,
}
pub struct Bridge {
    pub url: String,
    pub auth: String,
    stop: CancellationToken,
}
impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.cancel()
    }
}
impl Bridge {
    pub async fn open(req: &ChatRequest) -> AppResult<Option<Self>> {
        let Some(host) = req.tools.clone() else {
            return Ok(None);
        };
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}/mcp", listener.local_addr()?);
        let auth = format!("Bearer {}", uuid::Uuid::new_v4());
        let stop = CancellationToken::new();
        let state = Arc::new(Session {
            host,
            auth: auth.clone(),
            calls: AtomicUsize::new(0),
            stop: stop.clone(),
        });
        let router = axum::Router::new()
            .route("/mcp", axum::routing::post(serve))
            .with_state(state);
        let shutdown = stop.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await;
        });
        Ok(Some(Self { url, auth, stop }))
    }
}
async fn serve(State(s): State<Arc<Session>>, h: HeaderMap, Json(v): Json<Value>) -> Response {
    if h.contains_key("origin")
        || h.get("authorization").and_then(|v| v.to_str().ok()) != Some(s.auth.as_str())
        || s.stop.is_cancelled()
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let id = &v["id"];
    let result = match v["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":v["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"mesh","version":"1"}})
        }
        Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
        Some("ping") => json!({}),
        Some("tools/list") => {
            json!({"tools":s.host.tools().iter().map(|t|json!({"name":t.name,"description":t.description,"inputSchema":t.schema})).collect::<Vec<_>>()})
        }
        Some("tools/call") if s.calls.fetch_add(1, Ordering::Relaxed) < MAX_TOOL_ROUNDS => {
            let p = &v["params"];
            let name = p["name"].as_str().unwrap_or_default();
            tokio::select! {
            _=s.stop.cancelled()=>return StatusCode::GONE.into_response(),
            result=s.host.call(name,p.get("arguments").cloned().unwrap_or(json!({})))=>result.unwrap_or_else(|_|json!({"isError":true,"content":[{"type":"text","text":"Tool unavailable"}]}))
            }
        }
        _ => {
            return Json(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unavailable"}}),
            )
            .into_response()
        }
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}
