use super::*;
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    middleware::Next,
    response::Response,
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{collections::HashMap, time::Instant};
use subtle::ConstantTimeEq;

const COOKIE: &str = "mesh_device";
const DEVICES_KEY: &str = "remote_control_trusted_devices";
const LIFETIME: Duration = Duration::from_secs(90 * 24 * 3600);
const PENDING: Duration = Duration::from_secs(300);
const MAX_DEVICES: usize = 32;
const MAX_ATTEMPTS: u8 = 8;
const WINDOW: Duration = Duration::from_secs(60);

pub(super) fn fresh() -> AppResult<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| error("Secure random generator unavailable."))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
fn store(secrets: &dyn SecretStore) -> AppResult<String> {
    let value = fresh()?;
    secrets.set_secret(TOKEN_KEY, &value)?;
    Ok(value)
}
pub(super) async fn save(secrets: Arc<dyn SecretStore>) -> AppResult<String> {
    tokio::task::spawn_blocking(move || store(secrets.as_ref()))
        .await
        .map_err(|_| error("Keyring unavailable."))?
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceId(u64);
#[derive(Clone, Copy)]
pub enum DeviceAction {
    Trust,
    Reject,
    Revoke,
}
#[derive(Clone)]
pub struct Device {
    pub id: DeviceId,
    pub label: String,
    pub ip: IpAddr,
    pub code: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: DeviceId,
    label: String,
    ip: IpAddr,
    digest: String,
    expires: u64,
}
#[derive(Serialize, Deserialize)]
struct Registry {
    generation: String,
    records: Vec<Record>,
}
struct Session {
    record: Record,
    pending: Option<(Instant, String)>,
    expiry: CancellationToken,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |d| d.as_secs())
}
fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}
impl Session {
    fn new(
        record: Record,
        pending: Option<(Instant, String)>,
        generation: &CancellationToken,
    ) -> Self {
        let expiry = generation.child_token();
        let timer = expiry.clone();
        let ttl = Duration::from_secs(record.expires.saturating_sub(now()));
        tokio::spawn(async move {
            tokio::select! {_ = timer.cancelled()=>{},_ = tokio::time::sleep(ttl)=>timer.cancel()}
        });
        Self {
            record,
            pending,
            expiry,
        }
    }
    fn valid(&self) -> bool {
        !self.expiry.is_cancelled()
            && self.record.expires > now()
            && self
                .pending
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() < PENDING)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.expiry.cancel();
    }
}

pub(super) struct Access {
    pub token: String,
    sessions: Vec<Session>,
    attempts: HashMap<IpAddr, (Instant, u8)>,
    generation: CancellationToken,
}
impl Access {
    pub async fn load(
        secrets: Arc<dyn SecretStore>,
        shutdown: &CancellationToken,
    ) -> AppResult<Self> {
        let (token, records) = tokio::task::spawn_blocking(move || {
            let token = match secrets.get_secret(TOKEN_KEY) {
                Ok(s) if URL_SAFE_NO_PAD.decode(&s).is_ok_and(|v| v.len() == 32) => s,
                Err(AppError::NotFound(_)) => store(secrets.as_ref())?,
                _ => return Err(error("Unable to read remote keyring entry.")),
            };
            let records = match secrets.get_secret(DEVICES_KEY) {
                Ok(raw) => {
                    let list: Registry = serde_json::from_str(&raw)
                        .map_err(|_| error("Invalid device registry."))?;
                    if equal(&list.generation, &digest(&token)) {
                        list.records
                    } else {
                        Vec::new()
                    }
                }
                Err(AppError::NotFound(_)) => Vec::new(),
                Err(_) => return Err(error("Unable to read trusted devices.")),
            };
            Ok((token, records))
        })
        .await
        .map_err(|_| error("Keyring unavailable."))??;
        let generation = shutdown.child_token();
        let sessions = records
            .into_iter()
            .filter(|r| r.expires > now())
            .map(|r| Session::new(r, None, &generation))
            .collect();
        Ok(Self {
            token,
            sessions,
            attempts: Default::default(),
            generation,
        })
    }
    pub fn revoke(&mut self, token: String, shutdown: &CancellationToken) {
        self.generation.cancel();
        self.generation = shutdown.child_token();
        self.token = token;
        self.sessions.clear();
        self.attempts.clear();
    }

    pub fn devices(&self) -> Vec<Device> {
        self.sessions
            .iter()
            .filter(|s| s.valid())
            .map(|s| Device {
                id: s.record.id,
                label: s.record.label.clone(),
                ip: s.record.ip,
                code: s.pending.as_ref().map(|(_, code)| code.clone()),
            })
            .collect()
    }

    pub async fn manage(
        &mut self,
        secrets: Arc<dyn SecretStore>,
        id: DeviceId,
        action: DeviceAction,
    ) -> AppResult<()> {
        self.sessions.retain(Session::valid);
        let idx = self
            .sessions
            .iter()
            .position(|s| s.record.id == id)
            .ok_or_else(|| error("Device request expired."))?;
        match (action, self.sessions[idx].pending.is_some()) {
            (DeviceAction::Reject, true) => {
                self.sessions.remove(idx);
                return Ok(());
            }
            (DeviceAction::Trust, true) | (DeviceAction::Revoke, false) => {}
            _ => return Err(error("Device state changed.")),
        }
        let mut records = self
            .sessions
            .iter()
            .filter(|s| s.pending.is_none() && s.record.id != id)
            .map(|s| s.record.clone())
            .collect::<Vec<_>>();
        if matches!(action, DeviceAction::Trust) {
            records.push(self.sessions[idx].record.clone());
        }
        let list = Registry {
            generation: digest(&self.token),
            records,
        };
        tokio::task::spawn_blocking(move || {
            let value =
                serde_json::to_string(&list).map_err(|_| error("Cannot persist devices."))?;
            secrets.set_secret(DEVICES_KEY, &value)
        })
        .await
        .map_err(|_| error("Keyring unavailable."))??;
        if matches!(action, DeviceAction::Trust) {
            self.sessions[idx].pending = None;
        } else {
            self.sessions.remove(idx);
        }
        Ok(())
    }

    fn allowed(&mut self, ip: IpAddr) -> bool {
        self.attempts.retain(|_, (at, _)| at.elapsed() < WINDOW);
        if self.attempts.len() >= 1024 && !self.attempts.contains_key(&ip) {
            return false;
        }
        let (_, count) = self.attempts.entry(ip).or_insert((Instant::now(), 0));
        *count = count.saturating_add(1);
        *count <= MAX_ATTEMPTS
    }
    fn session(&self, h: &HeaderMap) -> Option<&Session> {
        let value = if let Some(v) = h.get(header::AUTHORIZATION) {
            v.to_str().ok()?.strip_prefix("Bearer ")?
        } else {
            h.get(header::COOKIE)?
                .to_str()
                .ok()?
                .split(';')
                .find_map(|kv| kv.trim().split_once('=').filter(|(k, _)| *k == COOKIE))?
                .1
        };
        let hash = digest(value);
        self.sessions
            .iter()
            .find(|s| s.valid() && equal(&s.record.digest, &hash))
    }
    fn authorize(&self, h: &HeaderMap) -> Option<CancellationToken> {
        // The QR secret can only request pairing, never read chats or open a socket.
        self.session(h)
            .filter(|s| s.pending.is_none())
            .map(|s| s.expiry.clone())
    }
}

fn same_origin(h: &HeaderMap) -> bool {
    if let Some(origin) = h.get(header::ORIGIN) {
        return h
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .is_some_and(|host| *origin == format!("http://{host}"));
    }
    true
}

pub(super) async fn headers(req: Request, next: Next) -> Response {
    // Explicitly allow only the socket on this origin, including in browsers
    // where connect-src 'self' does not cover the ws scheme.
    let ws = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|host| {
            host.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
        })
        .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
        .map(|host| format!(" ws://{host}"))
        .unwrap_or_default();
    let csp = format!("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; connect-src 'self'{ws}; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; object-src 'none'");
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    for (name, value) in [
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "no-store"),
        ("cross-origin-resource-policy", "same-origin"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp)
            .unwrap_or_else(|_| HeaderValue::from_static("default-src 'none'")),
    );
    res
}

pub(super) async fn authorize(
    State(server): State<Arc<Server>>,
    mut req: Request,
    next: Next,
) -> Response {
    let access = server.access.read().await;
    let Some(epoch) = access
        .authorize(req.headers())
        .filter(|t| !t.is_cancelled())
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !same_origin(req.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    req.extensions_mut().insert(epoch);
    drop(access);
    next.run(req).await
}

#[derive(Deserialize)]
pub(super) struct Pair {
    token: String,
}

pub(super) async fn pair(
    State(server): State<Arc<Server>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(input): Json<Pair>,
) -> Response {
    if !same_origin(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut access = server.access.write().await;
    if !access.allowed(addr.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    if !equal(&access.token, &input.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    access.attempts.remove(&addr.ip());
    access.sessions.retain(Session::valid);
    if let Some(s) = access.session(&h) {
        return status(s);
    }
    if access.sessions.len() >= MAX_DEVICES
        || access
            .sessions
            .iter()
            .filter(|s| s.pending.is_some())
            .count()
            >= 8
    {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let Ok(key) = fresh() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let id = DeviceId(u64::from_le_bytes(bytes));
    let code = format!("{:06}", id.0 % 1_000_000);
    if access
        .sessions
        .iter()
        .any(|s| s.record.id == id || s.pending.as_ref().is_some_and(|(_, c)| *c == code))
    {
        return StatusCode::CONFLICT.into_response();
    }
    let agent = h
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let label = ["iPhone", "iPad", "Android", "Windows", "Macintosh", "Linux"]
        .into_iter()
        .find(|platform| agent.contains(platform))
        .unwrap_or("Web")
        .to_owned();
    let record = Record {
        id,
        label,
        ip: addr.ip(),
        digest: digest(&key),
        expires: now().saturating_add(LIFETIME.as_secs()),
    };
    let session = Session::new(record, Some((Instant::now(), code)), &access.generation);
    let mut response = status(&session);
    access.sessions.push(session);
    let cookie = format!(
        "{COOKIE}={key}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict",
        LIFETIME.as_secs()
    );
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

fn status(session: &Session) -> Response {
    if let Some((_, code)) = &session.pending {
        (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status":"pending","code":code})),
        )
            .into_response()
    } else {
        Json(serde_json::json!({"status":"trusted"})).into_response()
    }
}

pub(super) async fn pair_status(State(server): State<Arc<Server>>, h: HeaderMap) -> Response {
    if !same_origin(&h) {
        return StatusCode::FORBIDDEN.into_response();
    }
    server
        .access
        .read()
        .await
        .session(&h)
        .map(status)
        .unwrap_or_else(|| StatusCode::UNAUTHORIZED.into_response())
}
