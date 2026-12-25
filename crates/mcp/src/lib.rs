//! MCP client. One in-flight RPC per session. Dropping an interrupted RPC discards its session.
pub mod import_local;
pub mod marketplace;
pub mod registry;
pub use core_domain::McpTransport;
use core_domain::{AppError, AppResult, McpServerConfig};
use reqwest::{Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{process::Stdio, sync::Arc, time::Duration};
use storage::SecretStore;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;
use url::Url;

const LIMIT: usize = 4 * 1024 * 1024;
const VERSION: &str = "2025-11-25";
const TIMEOUT: Duration = Duration::from_secs(60);
fn err(msg: &str) -> AppError {
    AppError::Provider(msg.into())
}
fn invalid() -> AppError {
    AppError::Validation("Invalid MCP response or manifest".into())
}
fn client() -> AppResult<Client> {
    Client::builder()
        .user_agent("agent-mesh/1")
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(8))
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| err("MCP client unavailable"))
}
async fn bytes(mut res: Response) -> AppResult<Vec<u8>> {
    if !res.status().is_success() {
        return Err(err("Source unavailable"));
    }
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| err("MCP read failed"))? {
        if data.len() + chunk.len() > LIMIT {
            return Err(invalid());
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}
async fn get(client: &Client, url: Url) -> AppResult<Vec<u8>> {
    bytes(
        client
            .get(url)
            .send()
            .await
            .map_err(|_| err("Source unavailable"))?,
    )
    .await
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
pub struct McpToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct McpToolOutput {
    #[serde(default)]
    pub content: Vec<Value>,
    #[serde(rename = "isError", default)]
    pub is_error: bool,
    #[serde(
        rename = "structuredContent",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub structured_content: Option<Value>,
}

pub struct McpClient {
    config: McpServerConfig,
    secrets: Arc<dyn SecretStore>,
    session: Mutex<Option<Session>>,
}
struct Session {
    io: Io,
    id: u64,
    version: String,
}
enum Io {
    Stdio {
        _child: Box<Child>,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    },
    Http {
        client: Client,
        url: Url,
        auth: Option<String>,
        session: Option<reqwest::header::HeaderValue>,
    },
}
fn command(command: &str) -> AppResult<Command> {
    #[cfg(windows)]
    if command.eq_ignore_ascii_case("npx") {
        // Windows npx.cmd is a shell script. Invoke its Node entry point directly.
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths).filter(|p| p.is_absolute()) {
                let js = dir.join("node_modules/npm/bin/npx-cli.js");
                let node = dir.join("node.exe");
                if js.is_file() && node.is_file() {
                    let mut c = Command::new(node);
                    c.arg(js);
                    return Ok(c);
                }
            }
        }
        return Err(err("npx entry point unavailable"));
    }
    Ok(Command::new(command))
}
impl McpClient {
    pub fn new(config: McpServerConfig, secrets: Arc<dyn SecretStore>) -> AppResult<Self> {
        config.validate()?;
        Ok(Self {
            config,
            secrets,
            session: Mutex::new(None),
        })
    }
    async fn open(&self) -> AppResult<Session> {
        let store = self.secrets.clone();
        let transport = self.config.transport.clone();
        let setup = tokio::task::spawn_blocking(move || -> AppResult<_> {
            match transport {
                McpTransport::Stdio {
                    command: exe,
                    args,
                    env_secret_keys,
                } => {
                    let mut cmd = command(&exe)?;
                    cmd.env_clear()
                        .args(args)
                        .kill_on_drop(true)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    #[cfg(windows)]
                    cmd.creation_flags(0x08000000);
                    for k in [
                        "PATH",
                        "SystemRoot",
                        "HOME",
                        "USERPROFILE",
                        "TEMP",
                        "TMP",
                        "TMPDIR",
                        "APPDATA",
                        "LOCALAPPDATA",
                        "LANG",
                    ] {
                        if let Some(v) = std::env::var_os(k) {
                            cmd.env(k, v);
                        }
                    }
                    for (k, key) in env_secret_keys {
                        cmd.env(k, store.get_secret(&key)?);
                    }
                    Ok((Some(cmd), None))
                }
                McpTransport::Http {
                    url,
                    auth_secret_key,
                } => Ok((
                    None,
                    Some((
                        core_domain::validate_mcp_url(&url)?,
                        auth_secret_key.map(|k| store.get_secret(&k)).transpose()?,
                    )),
                )),
            }
        })
        .await
        .map_err(|_| err("MCP setup failed"))??;
        let io = match setup {
            (Some(mut cmd), _) => {
                let mut child = cmd.spawn().map_err(|_| err("MCP executable unavailable"))?;
                Io::Stdio {
                    input: child.stdin.take().ok_or_else(invalid)?,
                    output: BufReader::new(child.stdout.take().ok_or_else(invalid)?),
                    _child: Box::new(child),
                }
            }
            (_, Some((url, auth))) => Io::Http {
                url,
                auth,
                client: client()?,
                session: None,
            },
            _ => return Err(invalid()),
        };
        let mut session = Session {
            io,
            id: 0,
            version: VERSION.into(),
        };
        let init=session.rpc("initialize",json!({"protocolVersion":VERSION,"clientInfo":{"name":"agent-mesh","version":env!("CARGO_PKG_VERSION")},"capabilities":{}})).await?;
        let version = init["protocolVersion"].as_str().ok_or_else(invalid)?;
        if !matches!(
            version,
            VERSION | "2025-06-18" | "2025-03-26" | "2024-11-05"
        ) {
            return Err(err("Unsupported MCP version"));
        }
        session.version = version.into();
        session
            .exchange(
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                None,
            )
            .await?;
        Ok(session)
    }
    async fn invoke(
        &self,
        method: &str,
        params: Value,
        cancel: CancellationToken,
    ) -> AppResult<Value> {
        let work = async {
            let mut slot = self.session.lock().await;
            let mut live = match slot.take() {
                Some(s) => s,
                None => self.open().await?,
            };
            let result = if method == "initialize" {
                Value::Null
            } else {
                live.rpc(method, params).await?
            };
            *slot = Some(live);
            Ok(result)
        };
        tokio::select! {biased;
        _=cancel.cancelled()=>Err(AppError::Cancelled),
        result=tokio::time::timeout(TIMEOUT,work)=>result.map_err(|_|err("MCP timed out"))?
        }
    }
    pub async fn initialize(&self) -> AppResult<()> {
        self.invoke("initialize", json!({}), CancellationToken::new())
            .await
            .map(drop)
    }
    pub async fn health(&self) -> AppResult<()> {
        self.invoke("ping", json!({}), CancellationToken::new())
            .await
            .map(drop)
    }
    pub async fn list_tools(&self) -> AppResult<Vec<McpToolDescriptor>> {
        let mut params = json!({});
        let mut tools = vec![];
        let mut seen = std::collections::HashSet::new();
        for _ in 0..32 {
            let result = self
                .invoke("tools/list", params, CancellationToken::new())
                .await?;
            let page: Vec<McpToolDescriptor> =
                serde_json::from_value(result["tools"].clone()).map_err(|_| invalid())?;
            for t in page {
                if !valid_name(&t.name)
                    || !t.input_schema.is_object()
                    || t.description.len() > 8192
                    || tools.len() >= 512
                    || !seen.insert(t.name.clone())
                {
                    return Err(invalid());
                }
                tools.push(t)
            }
            let Some(cursor) = result["nextCursor"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(tools);
            };
            params = json!({"cursor":cursor});
        }
        Err(invalid())
    }
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> AppResult<McpToolOutput> {
        if !valid_name(name) || !arguments.is_object() {
            return Err(invalid());
        }
        let result = self
            .invoke(
                "tools/call",
                json!({"name":name,"arguments":arguments}),
                cancel,
            )
            .await?;
        serde_json::from_value(result).map_err(|_| invalid())
    }
}
fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl Session {
    async fn rpc(&mut self, method: &str, params: Value) -> AppResult<Value> {
        self.id += 1;
        let id = self.id;
        let mut response = self
            .exchange(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                Some(id),
            )
            .await?;
        if response["jsonrpc"] != "2.0" || response["id"] != id || response.get("error").is_some() {
            return Err(err("MCP request failed"));
        }
        response
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(invalid)
    }
    async fn exchange(&mut self, request: Value, id: Option<u64>) -> AppResult<Value> {
        match &mut self.io {
            Io::Stdio { input, output, .. } => {
                let mut data = serde_json::to_vec(&request).map_err(|_| invalid())?;
                data.push(b'\n');
                input.write_all(&data).await?;
                input.flush().await?;
                let Some(expected) = id else {
                    return Ok(Value::Null);
                };
                for _ in 0..512 {
                    data.clear();
                    if (&mut *output)
                        .take(LIMIT as u64)
                        .read_until(b'\n', &mut data)
                        .await?
                        == 0
                        || data.len() >= LIMIT
                    {
                        return Err(invalid());
                    }
                    let frame: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
                    if frame.get("method").is_none() && frame["id"] == expected {
                        return Ok(frame);
                    }
                    if let Some(server_id) = frame.get("id") {
                        let reply = if frame["method"] == "ping" {
                            json!({"jsonrpc":"2.0","id":server_id,"result":{}})
                        } else {
                            json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Unsupported"}})
                        };
                        input.write_all(format!("{reply}\n").as_bytes()).await?;
                    }
                }
                Err(invalid())
            }
            Io::Http {
                client,
                url,
                auth,
                session,
            } => {
                let mut post = client
                    .post(url.clone())
                    .header("Accept", "application/json, text/event-stream")
                    .json(&request);
                if request["method"] != "initialize" {
                    post = post.header("MCP-Protocol-Version", &self.version);
                }
                if let Some(key) = auth {
                    post = post.bearer_auth(key.as_str());
                }
                if let Some(sid) = session {
                    post = post.header("Mcp-Session-Id", sid.clone());
                }
                let res = post
                    .send()
                    .await
                    .map_err(|_| err("MCP server unavailable"))?;
                if !res.status().is_success() {
                    return Err(err("MCP request rejected"));
                }
                if request["method"] == "initialize" {
                    *session = res.headers().get("Mcp-Session-Id").cloned();
                }
                let Some(id) = id else { return Ok(Value::Null) };
                if res
                    .headers()
                    .get("content-type")
                    .and_then(|h| h.to_str().ok())
                    .is_some_and(|c| c.starts_with("text/event-stream"))
                {
                    return read_sse(res, id).await;
                }
                serde_json::from_slice(&bytes(res).await?).map_err(|_| invalid())
            }
        }
    }
}
async fn read_sse(mut res: Response, id: u64) -> AppResult<Value> {
    let (mut line, mut data) = (Vec::new(), Vec::new());
    while let Some(bytes) = res.chunk().await.map_err(|_| invalid())? {
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if data.len() + line.len() + part.len() > LIMIT {
                return Err(invalid());
            }
            line.extend_from_slice(part);
            if !line.ends_with(b"\n") {
                continue;
            }
            let raw = line.strip_suffix(b"\n").unwrap_or_default();
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            if raw.is_empty() && !data.is_empty() {
                let frame: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
                if frame["id"] == id && frame.get("method").is_none() {
                    return Ok(frame);
                }
                data.clear()
            } else if let Some(payload) = raw.strip_prefix(b"data:") {
                data.extend_from_slice(payload);
                data.push(b'\n')
            }
            line.clear();
        }
    }
    Err(invalid())
}
