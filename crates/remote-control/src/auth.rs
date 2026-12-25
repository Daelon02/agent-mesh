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
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use tokio::time::Instant;

const COOKIE: &str = "mesh_device";
const SECURE_COOKIE: &str = "__Host-mesh_device";
const DEVICES_KEY: &str = "remote_control_trusted_devices";
const PENDING: Duration = Duration::from_secs(300);
const TICKET_TTL: Duration = Duration::from_secs(90);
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

struct PairingTicket {
    hash: [u8; 32],
    expires: Instant,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceId(u64);
#[derive(Clone)]
pub enum DeviceAction {
    Trust,
    Reject,
    Revoke,
    SetScope(DeviceScope),
    ToggleProject(core_domain::WorkspaceId),
}
#[derive(Clone)]
pub struct Device {
    pub id: DeviceId,
    pub label: String,
    pub ip: IpAddr,
    pub code: Option<String>,
    pub scope: DeviceScope,
    pub key_bound: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    id: DeviceId,
    label: String,
    ip: IpAddr,
    digest: String,
    expires: u64,
    #[serde(default)]
    issued: u64,
    #[serde(default)]
    scope: DeviceScope,
    #[serde(default)]
    pubkey: Option<String>,
    #[serde(default)]
    tls: bool,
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
    proofs: proof::Proofs,
    last_ip: IpAddr,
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
            last_ip: record.ip,
            record,
            pending,
            expiry,
            proofs: Default::default(),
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
    token: String,
    sessions: Vec<Session>,
    attempts: HashMap<IpAddr, (Instant, u8)>,
    generation: CancellationToken,
    tickets: std::collections::VecDeque<PairingTicket>,
    pub tls: bool,
}
impl Access {
    pub async fn load(
        secrets: Arc<dyn SecretStore>,
        shutdown: &CancellationToken,
        lifetime: Duration,
        tls: bool,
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
            .map(|mut r| {
                r.expires = r.expires.min(r.issued.saturating_add(lifetime.as_secs()));
                r
            })
            .filter(|r| r.expires > now() && (!r.tls || r.pubkey.is_some()))
            .map(|r| Session::new(r, None, &generation))
            .collect();
        Ok(Self {
            token,
            sessions,
            attempts: Default::default(),
            tickets: Default::default(),
            generation,
            tls,
        })
    }
    pub fn issue(&mut self, url: &str) -> AppResult<(String, std::time::Instant)> {
        let ticket = fresh()?;
        let expires = Instant::now() + TICKET_TTL;
        self.tickets.retain(|t| t.expires > Instant::now());
        if self.tickets.len() >= 3 {
            self.tickets.pop_front();
        }
        self.tickets.push_back(PairingTicket {
            hash: ticket_hash(&ticket).ok_or_else(|| error("Invalid ticket."))?,
            expires,
        });
        Ok((format!("{url}/#ticket={ticket}"), expires.into_std()))
    }
    pub fn clear_tickets(&mut self) {
        self.tickets.clear();
    }
    fn consume(&mut self, value: &str) -> Option<[u8; 32]> {
        let hash = ticket_hash(value)?;
        let idx = self
            .tickets
            .iter()
            .position(|t| t.expires > Instant::now() && bool::from(t.hash.ct_eq(&hash)))?;
        self.tickets.remove(idx).map(|t| t.hash)
    }
    pub fn revoke(&mut self, token: String, shutdown: &CancellationToken) {
        self.generation.cancel();
        self.generation = shutdown.child_token();
        self.token = token;
        self.sessions.clear();
        self.attempts.clear();
        self.clear_tickets();
        tracing::info!("Remote access revoked for all devices");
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
                scope: s.record.scope.clone(),
                key_bound: s.record.pubkey.is_some(),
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
        let mut updated = self.sessions[idx].record.clone();
        let action = match action {
            DeviceAction::ToggleProject(project) => {
                let DeviceScope::Projects(mut ids) = updated.scope.clone() else {
                    return Err(error("Select project access first."));
                };
                if ids.contains(&project) {
                    ids.retain(|id| *id != project)
                } else {
                    ids.push(project)
                }
                DeviceAction::SetScope(DeviceScope::Projects(ids))
            }
            other => other,
        };
        let operation = match (&action, self.sessions[idx].pending.is_some()) {
            (DeviceAction::Reject, true) => {
                self.sessions.remove(idx);
                tracing::info!("Remote device {} rejected", id.0);
                return Ok(());
            }
            (DeviceAction::Trust, true) => "trusted",
            (DeviceAction::Revoke, false) => "revoked",
            (DeviceAction::SetScope(scope), pending) => {
                if updated.scope == *scope {
                    return Ok(());
                }
                if pending {
                    self.sessions[idx].record.scope = scope.clone();
                    return Ok(());
                }
                updated.scope = scope.clone();
                "scope changed"
            }
            _ => return Err(error("Device state changed.")),
        };
        let mut records = self
            .sessions
            .iter()
            .filter(|s| s.pending.is_none() && s.record.id != id)
            .map(|s| s.record.clone())
            .collect::<Vec<_>>();
        if !matches!(action, DeviceAction::Revoke) {
            records.push(updated.clone());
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
        // Dropping the old session also invalidates its sockets and unused proofs.
        if matches!(action, DeviceAction::Revoke) {
            self.sessions.remove(idx);
        } else {
            self.sessions[idx] = Session::new(updated, None, &self.generation);
        }
        tracing::info!("Remote device {} {}", id.0, operation);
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
    fn session(&self, h: &HeaderMap) -> Option<usize> {
        let value = if let Some(v) = h.get(header::AUTHORIZATION) {
            v.to_str().ok()?.strip_prefix("Bearer ")?
        } else {
            let name = if self.tls { SECURE_COOKIE } else { COOKIE };
            h.get(header::COOKIE)?
                .to_str()
                .ok()?
                .split(';')
                .find_map(|kv| kv.trim().split_once('=').filter(|(k, _)| *k == name))?
                .1
        };
        let hash = digest(value);
        self.sessions
            .iter()
            .position(|s| s.valid() && s.record.tls == self.tls && equal(&s.record.digest, &hash))
    }
    pub fn challenge(&mut self, h: &HeaderMap) -> Option<String> {
        let idx = self.session(h)?;
        let session = &mut self.sessions[idx];
        if session.pending.is_some() || session.record.pubkey.is_none() {
            return None;
        }
        session.proofs.issue()
    }
    pub fn verify(
        &mut self,
        h: &HeaderMap,
        method: &str,
        path: &str,
        ip: IpAddr,
    ) -> Option<(DeviceScope, CancellationToken)> {
        let idx = self.session(h)?;
        let session = &mut self.sessions[idx];
        if session.pending.is_some() {
            return None;
        }
        if let Some(key) = &session.record.pubkey {
            let ok = if path == "/ws/v1" {
                session.proofs.accept_socket(h)
            } else {
                session.proofs.verify(h, key, method, path)
            };
            if !ok {
                tracing::warn!(
                    "Remote device {} invalid signature or proof",
                    session.record.id.0
                );
                return None;
            }
        }
        if session.last_ip != ip {
            tracing::info!(
                "Remote device {} connected from new IP {}",
                session.record.id.0,
                ip
            );
            session.last_ip = ip;
        }
        Some((session.record.scope.clone(), session.expiry.clone()))
    }
    pub fn socket_ticket(&mut self, h: &HeaderMap, ip: IpAddr) -> Option<String> {
        self.verify(h, "POST", "/api/v1/auth/ws-ticket", ip)?;
        let idx = self.session(h)?;
        self.sessions[idx].proofs.socket_ticket()
    }
}

pub(super) fn same_origin(h: &HeaderMap, tls: bool) -> bool {
    let scheme = if tls { "https" } else { "http" };
    h.get(header::ORIGIN).is_none_or(|origin| {
        h.get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .is_some_and(|host| *origin == format!("{scheme}://{host}"))
    })
}
pub(super) async fn headers(
    State(server): State<Arc<Server>>,
    req: Request,
    next: Next,
) -> Response {
    // Explicitly allow only the socket on this origin, including in browsers
    // where connect-src 'self' does not cover the ws scheme.
    let scheme = if server.identity.is_some() {
        "wss"
    } else {
        "ws"
    };
    let ws = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .filter(|host| {
            host.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-:[]".contains(&c))
        })
        .and_then(|host| host.parse::<axum::http::uri::Authority>().ok())
        .map(|host| format!(" {scheme}://{host}"))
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
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    mut req: Request,
    next: Next,
) -> Response {
    if !same_origin(req.headers(), server.identity.is_some()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some((scope, epoch)) = server.access.write().await.verify(
        req.headers(),
        req.method().as_str(),
        req.uri().path(),
        addr.ip(),
    ) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if let Err(code) = scope.authorize_path(&server, &mut req).await {
        return code.into_response();
    }
    if epoch.is_cancelled() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    req.extensions_mut().insert(epoch);
    req.extensions_mut().insert(scope);
    next.run(req).await
}
fn ticket_hash(ticket: &str) -> Option<[u8; 32]> {
    let raw = URL_SAFE_NO_PAD.decode(ticket).ok()?;
    (raw.len() == 32).then(|| Sha256::digest(raw).into())
}
fn sas(fingerprint: &str, spki: &[u8], ticket: &[u8; 32]) -> String {
    let bytes = Sha256::new()
        .chain_update(fingerprint.as_bytes())
        .chain_update(spki)
        .chain_update(ticket)
        .finalize();
    let n = bytes
        .iter()
        .fold(0u32, |acc, b| (acc * 256 + u32::from(*b)) % 1_000_000);
    format!("{n:06}")
}
#[derive(Deserialize)]
pub(super) struct Pair {
    ticket: String,
    pubkey: Option<String>,
}
pub(super) async fn pair(
    State(server): State<Arc<Server>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(input): Json<Pair>,
) -> Response {
    let mut access = server.access.write().await;
    if !same_origin(&h, access.tls) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !access.allowed(addr.ip()) {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    let Some(hash) = access.consume(&input.ticket) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let spki = match input.pubkey.as_deref() {
        Some(k) => match proof::spki(k) {
            Some(bytes) => bytes,
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
        None if !access.tls => Vec::new(),
        None => return StatusCode::BAD_REQUEST.into_response(),
    };
    access.attempts.remove(&addr.ip());
    access.sessions.retain(Session::valid);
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
    let fp = server
        .identity
        .as_ref()
        .map_or("", |i| i.fingerprint.as_str());
    let code = sas(fp, &spki, &hash);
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
        expires: now().saturating_add(server.lifetime.as_secs()),
        issued: now(),
        tls: access.tls,
        scope: DeviceScope::FullAccess,
        pubkey: input.pubkey,
    };
    let session = Session::new(record, Some((Instant::now(), code)), &access.generation);
    let mut response = status(&session, fp);
    access.sessions.push(session);
    tracing::info!(
        "Remote pairing requested for device {} from {}",
        id.0,
        addr.ip()
    );
    let (name, flags) = if access.tls {
        (SECURE_COOKIE, "; Secure")
    } else {
        (COOKIE, "")
    };
    let cookie = format!(
        "{name}={key}; Path=/; Max-Age={}; HttpOnly; SameSite=Strict{flags}",
        server.lifetime.as_secs()
    );
    if let Ok(cookie) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}
fn status(session: &Session, fp: &str) -> Response {
    let bound = session.record.pubkey.is_some();
    if let Some((_, code)) = &session.pending {
        (
            StatusCode::ACCEPTED,
            Json(
                serde_json::json!({"status":"pending","code":code,"fingerprint":fp,"bound":bound}),
            ),
        )
            .into_response()
    } else {
        Json(serde_json::json!({"status":"trusted","bound":bound})).into_response()
    }
}
pub(super) async fn pair_status(State(server): State<Arc<Server>>, h: HeaderMap) -> Response {
    let access = server.access.read().await;
    if !same_origin(&h, access.tls) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let fp = server
        .identity
        .as_ref()
        .map_or("", |i| i.fingerprint.as_str());
    access
        .session(&h)
        .map(|idx| status(&access.sessions[idx], fp))
        .unwrap_or_else(|| StatusCode::UNAUTHORIZED.into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn ticket_expiry_capacity_and_cancel() -> AppResult<()> {
        let mut a = Access::load(
            Arc::new(storage::InMemorySecretStore::default()),
            &CancellationToken::new(),
            PENDING,
            true,
        )
        .await?;
        let first = a.issue("")?.0;
        for _ in 0..3 {
            a.issue("")?;
        }
        assert_eq!(a.tickets.len(), 3);
        assert!(a.consume(first.trim_start_matches("/#ticket=")).is_none());
        let link = a.issue("")?.0;
        tokio::time::advance(TICKET_TTL).await;
        assert!(a.consume(link.trim_start_matches("/#ticket=")).is_none());
        a.issue("")?;
        a.clear_tickets();
        assert!(a.tickets.is_empty());
        Ok(())
    }
    #[test]
    fn sas_binds_certificate() {
        assert_ne!(sas("11:22", &[2], &[1; 32]), sas("11:23", &[2], &[1; 32]));
    }
}
