use super::*;
use qrcode::QrCode;
use remote_control::{RemoteControlConfig, RemoteControlHandle};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Off,
    Local,
    Network,
}

pub struct State {
    pub handle: Option<Arc<RemoteControlHandle>>,
    pub scope: Scope,
    pub port: String,
    pub index: usize,
    pub qr: Option<Arc<QrCode>>,
    pub busy: bool,
}
impl State {
    pub fn new(mode: RemoteAccessMode) -> Self {
        Self {
            scope: match mode {
                RemoteAccessMode::Disabled => Scope::Off,
                RemoteAccessMode::LoopbackOnly { .. } => Scope::Local,
                RemoteAccessMode::Lan { .. } => Scope::Network,
            },
            port: RemoteControlConfig::from(mode).port.to_string(),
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
        Some(if self.scope == Scope::Network {
            RemoteAccessMode::Lan { port }
        } else {
            RemoteAccessMode::LoopbackOnly { port }
        })
    }
}

#[derive(Clone)]
pub enum Input {
    Scope(Scope),
    Port(String),
    Apply,
    Changed(
        RemoteAccessMode,
        Result<Option<Arc<RemoteControlHandle>>, ()>,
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
    Qr(Arc<QrCode>),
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
                if state.running().is_some() && self.settings.values.remote_control.mode == mode {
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
                        let Some(addr) = RemoteControlConfig::from(mode).address() else {
                            return Ok(None);
                        };
                        RemoteControlHandle::start(
                            addr,
                            engine,
                            Arc::new(storage::KeyringSecretStore),
                        )
                        .await
                        .map(|server| Some(Arc::new(server)))
                        .map_err(|_| ())
                    },
                    move |r| Msg::Remote(Input::Changed(mode, r)),
                );
            }
            Input::Changed(mode, result) => {
                state.busy = false;
                state.index = 0;
                self.settings.values.remote_control.mode = match result {
                    Ok(handle) => {
                        state.handle = handle;
                        mode
                    }
                    Err(()) => {
                        self.notice = Some((
                            "Could not start the server. Check the port and system keyring.".into(),
                            true,
                        ));
                        RemoteAccessMode::Disabled
                    }
                };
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
            Input::ToggleQr if state.qr.is_some() => state.qr = None,
            Input::ToggleQr | Input::CopyLink | Input::Rotate => {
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
                        let link = server.pairing_link(index).await.map_err(|_| ())?;
                        if matches!(input, Input::CopyLink) {
                            return Ok(Output::Link(link));
                        }
                        QrCode::new(link.as_bytes())
                            .map(|code| Output::Qr(Arc::new(code)))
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
                    Ok(Output::Qr(code)) => state.qr = Some(code),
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
            Input::Tick => {}
            Input::Closed => state.busy = false,
        }
        Task::none()
    }
}
