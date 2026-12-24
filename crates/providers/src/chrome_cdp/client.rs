use crate::failure;
use core_domain::{AppError, AppResult};
use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::{fs, net::TcpStream, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message, MaybeTlsStream, WebSocketStream};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(4);
const RPC_TIMEOUT: Duration = Duration::from_secs(20);
const SCRIPT: &str = include_str!("page.js");

pub(super) struct Browser {
    client: Client,
    port: u16,
}

#[derive(Deserialize)]
struct Version {
    #[serde(rename = "webSocketDebuggerUrl")]
    websocket: String,
}

#[derive(Deserialize)]
struct Target {
    id: String,
}

fn localhost(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

impl Browser {
    pub async fn discover(profile: &Path) -> AppResult<Self> {
        let port_file = fs::read_to_string(profile.join("DevToolsActivePort"))
            .await
            .map_err(|_| AppError::Auth("open the isolated Chrome login window first".into()))?;
        let mut lines = port_file.lines();
        let port = lines
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&v| v != 0)
            .ok_or_else(|| failure("invalid Chrome debugging port"))?;
        let path = lines
            .next()
            .filter(|s| s.starts_with("/devtools/browser/"))
            .ok_or_else(|| failure("missing Chrome browser identifier"))?;
        let client = crate::http_client()?;
        let version: Version = client
            .get(format!("{}/json/version", localhost(port)))
            .timeout(DISCOVERY_TIMEOUT)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| AppError::Auth("reopen isolated Chrome profile".into()))?
            .json()
            .await
            .map_err(|_| failure("invalid Chrome version response"))?;
        if version.websocket != format!("ws://127.0.0.1:{port}{path}") {
            return Err(failure("Chrome profile no longer matches debugging port"));
        }
        Ok(Self { client, port })
    }

    pub async fn open(&self, page: &str) -> AppResult<Tab> {
        let mut url = self
            .client
            .put(format!("{}/json/new", localhost(self.port)))
            .build()
            .map_err(|_| failure("invalid Chrome target request"))?;
        url.url_mut().set_query(Some(page));
        *url.timeout_mut() = Some(DISCOVERY_TIMEOUT);
        let target: Target = self
            .client
            .execute(url)
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| failure("cannot open provider tab"))?
            .json()
            .await
            .map_err(|_| failure("invalid Chrome target"))?;
        if target.id.is_empty()
            || !target
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(failure("invalid Chrome target ID"));
        }
        // Only attach to a newly created tab on this profile's loopback port.
        let socket = format!("ws://127.0.0.1:{}/devtools/page/{}", self.port, target.id);
        let close_url = format!("{}/json/close/{}", localhost(self.port), target.id);
        match timeout(DISCOVERY_TIMEOUT, connect_async(socket)).await {
            Ok(Ok((ws, _))) => Ok(Tab {
                ws,
                close_url,
                serial: 0,
            }),
            _ => {
                self.close(&close_url).await;
                Err(failure("cannot connect to Chrome target"))
            }
        }
    }

    pub async fn close(&self, url: &str) {
        if self
            .client
            .get(url)
            .timeout(DISCOVERY_TIMEOUT)
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .is_err()
        {
            tracing::warn!("Could not close provider tab");
        }
    }
}

pub(super) struct Tab {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    pub close_url: String,
    serial: u64,
}

impl Tab {
    pub async fn evaluate<T: DeserializeOwned>(&mut self, args: Value) -> AppResult<T> {
        // Arguments are JSON data, never executable selector or prompt fragments.
        let expression = format!("({SCRIPT})({args})");
        let value = timeout(RPC_TIMEOUT, self.rpc("Runtime.evaluate", json!({
            "expression":expression, "returnByValue":true, "awaitPromise":true, "userGesture":true
        }))).await.map_err(|_| failure("Chrome evaluation timed out"))??;
        if value.get("exceptionDetails").is_some() {
            return Err(failure(
                "Chrome DOM evaluation failed, check selector configuration",
            ));
        }
        let data = value
            .pointer("/result/value")
            .ok_or_else(|| failure("missing Chrome evaluation result"))?;
        match data.get("error").and_then(Value::as_str) {
            Some("login") => Err(AppError::Auth("manual Chrome sign-in required".into())),
            Some("origin") => Err(failure("unexpected provider page")),
            Some("model") => Err(failure("requested subscription model is unavailable")),
            Some("thread") => Err(failure("requested chat did not load")),
            Some("upload") => Err(AppError::Attachment("The browser did not confirm the image upload. Check the model and attachment controls.")),
            Some("draft") => Err(failure("composer already contains a draft")),
            Some(_) => Err(failure("provider controls unavailable, check selectors")),
            None => serde_json::from_value(data.to_owned())
                .map_err(|_| failure("invalid provider page result")),
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> AppResult<Value> {
        self.serial += 1;
        let id = self.serial;
        let payload = json!({"id":id,"method":method,"params":params});
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|_| failure("CDP write failed"))?;
        while let Some(frame) = self.ws.next().await {
            match frame.map_err(|_| failure("CDP read failed"))? {
                Message::Text(text) => {
                    if let Some(value) = response(&text, id)? {
                        return Ok(value);
                    }
                }
                Message::Close(_) => break,
                _ => continue,
            }
        }
        Err(failure("Chrome disconnected"))
    }
}

fn response(text: &str, id: u64) -> AppResult<Option<Value>> {
    let mut message: Value =
        serde_json::from_str(text).map_err(|_| failure("malformed CDP message"))?;
    if message.get("id").and_then(Value::as_u64) != Some(id) {
        return Ok(None); // notifications and late replies after cancellation
    }
    if message.get("error").is_some() {
        return Err(failure("CDP command failed"));
    }
    message
        .get_mut("result")
        .map(Value::take)
        .map(Some)
        .ok_or_else(|| failure("missing CDP result"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correlates_rpc_and_does_not_echo_diagnostics() -> AppResult<()> {
        assert_eq!(response(r#"{"method":"Page.loadEventFired"}"#, 4)?, None);
        assert_eq!(response(r#"{"id":1,"result":{}}"#, 4)?, None);
        assert_eq!(
            response(r#"{"id":4,"result":{"result":{"value":"ok"}}}"#, 4)?,
            Some(json!({"result":{"value":"ok"}}))
        );
        assert!(response("invalid", 4).is_err());
        assert!(response(r#"{"id":4}"#, 4).is_err());
        let err = response(r#"{"id":4,"error":{"message":"private-detail"}}"#, 4);
        assert!(matches!(err, Err(AppError::Provider(text)) if !text.contains("private-detail")));
        Ok(())
    }
}

#[cfg(all(test, feature = "chrome-smoke"))]
#[path = "smoke.rs"]
mod smoke;
