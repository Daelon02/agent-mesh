use super::*;
use qrcode::QrCode;
use remote_control::{RemoteControlHandle, DEFAULT_PORT};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Off,
    Local,
    Vpn,
    Network,
}

pub struct State {
    pub handle: Option<Arc<RemoteControlHandle>>,
    pub scope: Scope,
    pub port: String,
    pub index: usize,
    pub qr: Option<(Arc<QrCode>, Instant)>,
    pub tls: bool,
    pub ttl: RemoteSessionTtl,
    pub busy: bool,
}
impl State {
    pub fn new(settings: RemoteControlSettings) -> Self {
        Self {
            tls: settings.tls_enabled,
            ttl: settings.session_ttl,
            scope: match settings.mode {
                RemoteAccessMode::Disabled => Scope::Off,
                RemoteAccessMode::LoopbackOnly { .. } => Scope::Local,
                RemoteAccessMode::TailscaleOnly { .. } => Scope::Vpn,
                RemoteAccessMode::Lan { .. } => Scope::Network,
            },
            port: match settings.mode {
                RemoteAccessMode::Disabled => DEFAULT_PORT,
                RemoteAccessMode::LoopbackOnly { port }
                | RemoteAccessMode::Lan { port }
                | RemoteAccessMode::TailscaleOnly { port } => port,
            }
            .to_string(),
            handle: None,
            index: 0,
            qr: None,
            busy: false,
        }
    }
    pub fn running(&self) -> Option<&Arc<RemoteControlHandle>> {
        self.handle.as_ref().filter(|s| s.running())
    }
    fn mode(&self) -> Option<RemoteAccessMode> {
        if self.scope == Scope::Off {
            return Some(RemoteAccessMode::Disabled);
        }
        let port = self.port.parse::<u16>().ok().filter(|p| *p != 0)?;
        Some(if self.scope == Scope::Vpn {
            RemoteAccessMode::TailscaleOnly { port }
        } else if self.scope == Scope::Network {
            RemoteAccessMode::Lan { port }
        } else {
            RemoteAccessMode::LoopbackOnly { port }
        })
    }
}

#[derive(Clone)]
pub enum Input {
    Scope(Scope),
    Tls(bool),
    Ttl(RemoteSessionTtl),
    CopyFingerprint,
    NewQr,
    Port(String),
    Apply,
    Changed(
        RemoteControlSettings,
        Result<Option<Arc<RemoteControlHandle>>, &'static str>,
    ),
    Address(usize),
    CopyUrl,
    CopyLink,
    ToggleQr,
    Rotate,
    Device(remote_control::DeviceId, remote_control::DeviceAction),
    Done(Result<Output, ()>),
    Tick,
    Closed,
}
#[derive(Clone)]
pub enum Output {
    Link(String),
    Qr(Arc<QrCode>, Instant),
    Rotated,
    Managed,
}

impl App {
    pub fn remote_visible(&self) -> bool {
        self.tab == Tab::Settings && self.settings.section == settings::Section::Remote
    }
    pub fn remote_update(&mut self, input: Input) -> Task<Msg> {
        if self.remote.busy && !matches!(input, Input::Changed(..) | Input::Done(_) | Input::Closed)
        {
            return Task::none();
        }
        let state = &mut self.remote;
        match input {
            Input::Tls(enabled) => state.tls = enabled,
            Input::Ttl(ttl) => state.ttl = ttl,
            Input::CopyFingerprint => {
                if let Some(fp) = state.running().and_then(|s| s.cert_fingerprint()) {
                    return iced::clipboard::write(fp.to_owned());
                }
            }
            Input::Scope(scope) => {
                state.scope = scope;
                state.qr = None;
            }
            Input::Port(text) => {
                if text.len() <= 5 && text.bytes().all(|c| c.is_ascii_digit()) {
                    state.port = text;
                }
            }
            Input::Apply => {
                let Some(mode) = state.mode() else {
                    self.notice = Some(("Use a port from 1 to 65535.".into(), true));
                    return Task::none();
                };
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                let config = RemoteControlSettings {
                    mode,
                    tls_enabled: state.tls,
                    session_ttl: state.ttl,
                };
                if state.running().is_some() && self.settings.values.remote_control == config {
                    return Task::none();
                }
                state.busy = true;
                state.qr = None;
                self.notice = None;
                let old = state.handle.take();
                return Task::perform(
                    async move {
                        if let Some(old) = old {
                            old.stop().await;
                        }
                        if mode == RemoteAccessMode::Disabled {
                            return Ok(None);
                        };
                        RemoteControlHandle::start(
                            config,
                            engine,
                            Arc::new(storage::KeyringSecretStore),
                        )
                        .await
                        .map(|server| Some(Arc::new(server)))
                        .map_err(|e| match e {
                            AppError::RemoteControl(msg) if msg == remote_control::NO_VPN => {
                                remote_control::NO_VPN
                            }
                            _ => "Could not start the server. Check the port and system keyring.",
                        })
                    },
                    move |r| Msg::Remote(Input::Changed(config, r)),
                );
            }
            Input::Changed(mode, result) => {
                state.busy = false;
                state.index = 0;
                match result {
                    Ok(handle) => {
                        state.handle = handle;
                        self.settings.values.remote_control = mode;
                    }
                    Err(reason) => {
                        self.notice = Some((reason.into(), true));
                        // A failed VPN-only apply must never restore a prior LAN binding.
                        self.settings.values.remote_control = RemoteControlSettings {
                            mode: RemoteAccessMode::Disabled,
                            ..mode
                        };
                    }
                }
                return self.persist_settings();
            }
            Input::Address(index) => {
                state.index = index;
                state.qr = None;
            }
            Input::CopyUrl => {
                if let Some(url) = state.running().and_then(|s| s.urls().get(state.index)) {
                    return iced::clipboard::write(url.clone());
                }
            }
            Input::ToggleQr if state.qr.is_some() => {
                state.qr = None;
                if let Some(server) = state.running().cloned() {
                    state.busy = true;
                    return Task::perform(
                        async move { server.cancel_pairing_tickets().await },
                        |()| Msg::Remote(Input::Closed),
                    );
                }
            }
            Input::NewQr | Input::ToggleQr | Input::CopyLink | Input::Rotate => {
                let Some(server) = state.running().cloned() else {
                    return Task::none();
                };
                let index = state.index;
                state.busy = true;
                if matches!(input, Input::Rotate) {
                    state.qr = None;
                }
                return Task::perform(
                    async move {
                        if matches!(input, Input::Rotate) {
                            return server
                                .rotate_token()
                                .await
                                .map(|_| Output::Rotated)
                                .map_err(|_| ());
                        }
                        if matches!(input, Input::NewQr) {
                            server.cancel_pairing_tickets().await;
                        }
                        let (link, expires) =
                            server.issue_pairing_link(index).await.map_err(|_| ())?;
                        if matches!(input, Input::CopyLink) {
                            return Ok(Output::Link(link));
                        }
                        QrCode::new(link.as_bytes())
                            .map(|code| Output::Qr(Arc::new(code), expires))
                            .map_err(|_| ())
                    },
                    |r| Msg::Remote(Input::Done(r)),
                );
            }
            Input::Device(id, action) => {
                let Some(server) = state.running().cloned() else {
                    return Task::none();
                };
                state.busy = true;
                state.qr = None;
                return Task::perform(
                    async move {
                        server
                            .manage_device(id, action)
                            .await
                            .map(|_| Output::Managed)
                            .map_err(|_| ())
                    },
                    |r| Msg::Remote(Input::Done(r)),
                );
            }
            Input::Done(result) => {
                state.busy = false;
                match result {
                    Ok(Output::Qr(code, expires)) => state.qr = Some((code, expires)),
                    Ok(Output::Managed) => self.notice = None,
                    Ok(Output::Link(link)) => return iced::clipboard::write(link),
                    Ok(Output::Rotated) => {
                        self.notice =
                            Some(("Token rotated. All devices disconnected.".into(), false))
                    }
                    Err(()) => {
                        self.notice = Some((
                            "Could not update pairing. Check the system keyring.".into(),
                            true,
                        ))
                    }
                }
            }
            Input::Tick => {
                if state
                    .qr
                    .as_ref()
                    .is_some_and(|(_, expires)| Instant::now() >= *expires)
                {
                    state.qr = None;
                }
            }
            Input::Closed => state.busy = false,
        }
        Task::none()
    }
}
