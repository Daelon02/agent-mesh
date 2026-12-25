//! Challenges and WebSocket permits are separate, bounded, per-device and single-use.
use super::*;
use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use p256::{
    ecdsa::{signature::Verifier, Signature, VerifyingKey},
    pkcs8::DecodePublicKey,
};
use serde_json::json;
use std::collections::VecDeque;
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(30);
const MAX_OUTSTANDING: usize = 64;
pub(super) fn spki(key: &str) -> Option<Vec<u8>> {
    let raw = URL_SAFE_NO_PAD.decode(key).ok()?;
    VerifyingKey::from_public_key_der(&raw).ok()?;
    Some(raw)
}
#[derive(Default)]
struct Permits(VecDeque<(String, Instant)>);
impl Permits {
    fn issue(&mut self) -> Option<String> {
        let value = auth::fresh().ok()?;
        if self.0.len() >= MAX_OUTSTANDING {
            self.0.pop_front();
        }
        self.0.push_back((value.clone(), Instant::now() + TTL));
        Some(value)
    }
    fn consume(&mut self, value: &str) -> bool {
        let Some(i) = self
            .0
            .iter()
            .position(|(v, expires)| v == value && *expires > Instant::now())
        else {
            return false;
        };
        self.0.remove(i);
        true
    }
}
#[derive(Default)]
pub(super) struct Proofs {
    nonces: Permits,
    sockets: Permits,
}
impl Proofs {
    pub fn issue(&mut self) -> Option<String> {
        self.nonces.issue()
    }
    pub fn socket_ticket(&mut self) -> Option<String> {
        self.sockets.issue()
    }
    pub fn accept_socket(&mut self, h: &HeaderMap) -> bool {
        h.get(header::SEC_WEBSOCKET_PROTOCOL)
            .and_then(|p| p.to_str().ok())
            .and_then(|p| p.strip_prefix("mesh."))
            .is_some_and(|v| self.sockets.consume(v))
    }
    pub fn verify(&mut self, h: &HeaderMap, key: &str, method: &str, path: &str) -> bool {
        let field = |name: &str| h.get(name).and_then(|v| v.to_str().ok());
        let Some(nonce) = field("x-mesh-nonce") else {
            return false;
        };
        if !self.nonces.consume(nonce) {
            return false;
        }
        let Some(sig) = field("x-mesh-signature")
            .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
            .and_then(|b| Signature::from_slice(&b).ok())
        else {
            return false;
        };
        let Some(public) = URL_SAFE_NO_PAD
            .decode(key)
            .ok()
            .and_then(|b| VerifyingKey::from_public_key_der(&b).ok())
        else {
            return false;
        };
        public
            .verify(
                format!("mesh-v1\n{nonce}\n{method}\n{path}").as_bytes(),
                &sig,
            )
            .is_ok()
    }
}
pub(super) async fn challenge(State(s): api::Host, h: HeaderMap) -> api::Reply {
    if !auth::same_origin(&h, s.identity.is_some()) {
        return Err(StatusCode::FORBIDDEN);
    }
    let nonce = s
        .access
        .write()
        .await
        .challenge(&h)
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(Json(json!({"nonce":nonce})))
}
pub(super) async fn ws_ticket(
    State(s): api::Host,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    h: HeaderMap,
) -> api::Reply {
    if !auth::same_origin(&h, s.identity.is_some()) {
        return Err(StatusCode::FORBIDDEN);
    }
    let ticket = s
        .access
        .write()
        .await
        .socket_ticket(&h, addr.ip())
        .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(Json(json!({"ws_ticket":ticket})))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn permits_expire_and_cannot_be_replayed() -> AppResult<()> {
        let mut permits = Permits::default();
        let first = permits.issue().ok_or_else(|| error("random unavailable"))?;
        let second = permits.issue().ok_or_else(|| error("random unavailable"))?;
        assert!(permits.consume(&first));
        assert!(!permits.consume(&first));
        tokio::time::advance(TTL).await;
        assert!(!permits.consume(&second));
        Ok(())
    }
}
