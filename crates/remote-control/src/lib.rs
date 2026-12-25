//! Browser access to the running desktop engine. No listener exists until start().
mod api;
mod attachments;
mod auth;
pub use auth::{Device, DeviceAction, DeviceId};
mod drafts;
mod live;
mod proof;
mod scope;
mod tls;
pub use scope::DeviceScope;

use axum::{
    extract::DefaultBodyLimit,
    http::header,
    middleware,
    response::{Html, IntoResponse},
    routing::{get, post},
    Router,
};
use core_domain::{AppError, AppResult, RemoteAccessMode, RemoteControlSettings};
use orchestrator::MeshOrchestrator;
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use storage::SecretStore;
use tokio::{
    net::TcpListener,
    sync::{Mutex, RwLock},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub const TOKEN_KEY: &str = "remote_control_server_token";
pub const DEFAULT_PORT: u16 = 8787;

pub const NO_VPN: &str = "No VPN address in 100.64.0.0/10. Connect Tailscale and try again.";
fn vpn(ip: &Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1])
}
fn bind_address(mode: RemoteAccessMode, ips: &[Ipv4Addr]) -> AppResult<SocketAddr> {
    let (ip, port) = match mode {
        RemoteAccessMode::Disabled => return Err(error("Remote Control is disabled.")),
        RemoteAccessMode::LoopbackOnly { port } => (Ipv4Addr::LOCALHOST, port),
        RemoteAccessMode::Lan { port } => (Ipv4Addr::UNSPECIFIED, port),
        RemoteAccessMode::TailscaleOnly { port } => (
            *ips.iter().find(|ip| vpn(ip)).ok_or_else(|| error(NO_VPN))?,
            port,
        ),
    };
    Ok(SocketAddr::from((ip, port)))
}

fn error(message: &str) -> AppError {
    AppError::RemoteControl(message.into())
}

struct Server {
    identity: Option<tls::Identity>,
    lifetime: Duration,
    instance: String,
    engine: MeshOrchestrator,
    access: RwLock<auth::Access>,
    shutdown: CancellationToken,
    clients: AtomicUsize,
    uploads: Arc<tokio::sync::Semaphore>,
    secrets: Arc<dyn SecretStore>,
    urls: Vec<String>,
}

pub struct RemoteControlHandle {
    addr: SocketAddr,
    server: Arc<Server>,
    task: Mutex<Option<JoinHandle<()>>>,
}

fn interfaces() -> Vec<Ipv4Addr> {
    let mut ips = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(ip) if ip.is_private() || vpn(&ip) => Some(ip),
            _ => None,
        })
        .collect::<Vec<_>>();
    ips.sort_unstable();
    ips.dedup();
    ips.push(Ipv4Addr::LOCALHOST);
    ips
}

impl RemoteControlHandle {
    pub async fn start(
        settings: RemoteControlSettings,
        engine: MeshOrchestrator,
        secrets: Arc<dyn SecretStore>,
    ) -> AppResult<Self> {
        let store = secrets.clone();
        let (bind_addr, ips, identity) = tokio::task::spawn_blocking(move || -> AppResult<_> {
            let ips = interfaces();
            let addr = bind_address(settings.mode, &ips)?;
            let identity = settings
                .tls_enabled
                .then(|| tls::identity(store.as_ref(), &ips))
                .transpose()?;
            Ok((addr, ips, identity))
        })
        .await
        .map_err(|_| error("Unable to initialize Remote Control."))??;
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|_| error("Unable to bind remote port."))?;
        let addr = listener.local_addr()?;
        let scheme = if settings.tls_enabled {
            "https"
        } else {
            "http"
        };
        let urls = if addr.ip().is_unspecified() {
            ips.iter()
                .map(|ip| format!("{scheme}://{ip}:{}", addr.port()))
                .collect()
        } else {
            vec![format!("{scheme}://{addr}")]
        };
        let lifetime = Duration::from_secs(settings.session_ttl.days() * 86400);
        let shutdown = CancellationToken::new();
        let access =
            auth::Access::load(secrets.clone(), &shutdown, lifetime, settings.tls_enabled).await?;
        let acceptor = identity.as_ref().map(|i| i.acceptor.clone());
        let server = Arc::new(Server {
            identity,
            lifetime,
            instance: auth::fresh()?,
            engine,
            access: RwLock::new(access),
            shutdown: shutdown.clone(),
            clients: AtomicUsize::new(0),
            uploads: Arc::new(tokio::sync::Semaphore::new(2)),
            secrets,
            urls,
        });
        let routes = Router::new()
            .route("/api/v1/snapshot", get(api::snapshot))
            .route("/api/v1/chats", post(api::create))
            .route(
                "/api/v1/chats/{chat_id}/messages",
                get(api::messages).post(api::send),
            )
            .route("/api/v1/chats/{chat_id}/cancel", post(api::cancel))
            .route("/api/v1/chats/{chat_id}/draft", get(drafts::read))
            .route(
                "/api/v1/chats/{chat_id}/draft/{revision}",
                axum::routing::patch(drafts::text).merge(
                    axum::routing::put(drafts::replace)
                        .layer(DefaultBodyLimit::max(attachments::MAX_UPLOAD)),
                ),
            )
            .route(
                "/api/v1/chats/{chat_id}/draft/{revision}/send",
                post(drafts::send),
            )
            .route(
                "/api/v1/chats/{chat_id}/draft/{revision}/files/{ordinal}/{kind}",
                get(drafts::file),
            )
            .route(
                "/api/v1/chats/{chat_id}/attachments",
                post(attachments::send).layer(DefaultBodyLimit::max(attachments::MAX_UPLOAD)),
            )
            .route(
                "/api/v1/messages/{message_id}/attachments/{ordinal}/{kind}",
                get(attachments::read),
            )
            .route(
                "/api/v1/chats/{chat_id}/model",
                axum::routing::patch(api::model),
            )
            .route("/api/v1/approvals/approve", post(api::approve))
            .route("/api/v1/approvals/reject", post(api::reject))
            .route("/api/v1/forward", post(api::forward))
            .route("/ws/v1", get(live::upgrade))
            .route_layer(middleware::from_fn_with_state(
                server.clone(),
                auth::authorize,
            ))
            .route(
                "/api/v1/auth/pair",
                post(auth::pair).layer(DefaultBodyLimit::max(1024)),
            )
            .route("/api/v1/auth/challenge", post(proof::challenge))
            .route("/api/v1/auth/ws-ticket", post(proof::ws_ticket))
            .route("/api/v1/auth/status", get(auth::pair_status))
            .route("/", get(|| async { Html(include_str!("web/index.html")) }))
            .route(
                "/favicon.svg",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "image/svg+xml")],
                        include_str!("../../ui-iced/assets/app-icon.svg"),
                    )
                }),
            )
            .route(
                "/icon-180.png",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "image/png")],
                        include_bytes!("../../ui-iced/assets/app-icon-180.png").as_slice(),
                    )
                }),
            )
            .route(
                "/app.css",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                        include_str!("web/app.css"),
                    )
                        .into_response()
                }),
            )
            .route(
                "/app.js",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                        concat!(
                            include_str!("web/app.js"),
                            "\n",
                            include_str!("web/device.js"),
                            "\n",
                            include_str!("web/files.js"),
                            "\n",
                            include_str!("web/drafts.js")
                        ),
                    )
                        .into_response()
                }),
            )
            .layer(DefaultBodyLimit::max(1024 * 1024))
            .layer(middleware::from_fn_with_state(
                server.clone(),
                auth::headers,
            ))
            .with_state(server.clone());
        let task = tokio::spawn(async move {
            if let Some(acceptor) = acceptor {
                tls::serve(listener, routes, acceptor, shutdown.clone()).await;
            } else {
                let _ = axum::serve(
                    listener,
                    routes.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(shutdown.clone().cancelled_owned())
                .await;
            }
            shutdown.cancel();
        });
        Ok(Self {
            addr,
            server,
            task: Mutex::new(Some(task)),
        })
    }
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
    pub fn urls(&self) -> &[String] {
        &self.server.urls
    }
    pub fn client_count(&self) -> usize {
        self.server.clients.load(Ordering::Relaxed)
    }
    pub fn devices(&self) -> Vec<Device> {
        self.server
            .access
            .try_read()
            .map(|a| a.devices())
            .unwrap_or_default()
    }
    pub async fn manage_device(&self, id: DeviceId, action: DeviceAction) -> AppResult<()> {
        self.server
            .access
            .write()
            .await
            .manage(self.server.secrets.clone(), id, action)
            .await
    }
    pub fn running(&self) -> bool {
        !self.server.shutdown.is_cancelled()
    }
    pub fn cert_fingerprint(&self) -> Option<&str> {
        self.server
            .identity
            .as_ref()
            .map(|i| i.fingerprint.as_str())
    }
    pub fn certificate_der(&self) -> Option<&[u8]> {
        self.server.identity.as_ref().map(|i| i.der.as_slice())
    }
    pub async fn issue_pairing_link(
        &self,
        index: usize,
    ) -> AppResult<(String, std::time::Instant)> {
        let url = self
            .urls()
            .get(index)
            .ok_or_else(|| error("Invalid connection address."))?;
        self.server.access.write().await.issue(url)
    }
    pub async fn cancel_pairing_tickets(&self) {
        self.server.access.write().await.clear_tickets();
    }
    pub async fn rotate_token(&self) -> AppResult<()> {
        let mut access = self.server.access.write().await;
        let token = auth::save(self.server.secrets.clone()).await?;
        access.revoke(token, &self.server.shutdown);
        Ok(())
    }
    pub async fn stop(&self) {
        self.server.shutdown.cancel();
        if let Some(mut task) = self.task.lock().await.take() {
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
    }
}
impl Drop for RemoteControlHandle {
    fn drop(&mut self) {
        self.server.shutdown.cancel()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vpn_never_falls_back() -> AppResult<()> {
        let mode = RemoteAccessMode::TailscaleOnly { port: DEFAULT_PORT };
        let mut ips = vec![
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::new(100, 63, 255, 255),
            Ipv4Addr::new(100, 128, 0, 1),
        ];
        assert!(matches!(
            bind_address(mode, &ips),
            Err(AppError::RemoteControl(_))
        ));
        let ip = Ipv4Addr::new(100, 64, 0, 1);
        ips.push(ip);
        assert_eq!(bind_address(mode, &ips)?.ip(), ip);
        Ok(())
    }
}
