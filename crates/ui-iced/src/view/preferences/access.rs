use super::*;
use crate::remote::{Input as Event, Scope};
use iced::widget::column;
use qrcode::QrCode;
use remote_control::DeviceScope;
use std::time::Instant;

impl App {
    pub(super) fn remote_preferences(&self) -> Ui<'_> {
        let lang = self.language();
        let state = &self.remote;
        let server = state.running();
        let status = match server {
            Some(s) => badge(
                localized!(
                    lang,
                    "Running · {} clients",
                    "Працює · Клієнтів {}",
                    s.client_count()
                ),
                ACCENT,
            ),
            None if state.busy => badge(lang.tr("Updating…"), AMBER),
            None => badge(lang.tr("Stopped"), MUTED),
        };
        let scope = |s, label| {
            tab(
                lang.tr(label),
                Msg::Remote(Event::Scope(s)),
                state.scope == s,
            )
        };
        let mut options = column![
            row![
                title(lang.tr("Browser access"), 17),
                horizontal_space(),
                status
            ]
            .align_y(Center),
            row![
                scope(Scope::Off, "Off"),
                scope(Scope::Local, "This device only (127.0.0.1)")
            ]
            .spacing(4),
            row![
                scope(Scope::Vpn, "VPN / Tailscale only"),
                badge(lang.tr("Recommended"), ACCENT)
            ]
            .spacing(8)
            .align_y(Center),
            scope(Scope::Network, "Local Network (LAN)"),
            row![
                note("TLS (HTTPS/WSS)"),
                horizontal_space(),
                tab(lang.tr("On"), Msg::Remote(Event::Tls(true)), state.tls),
                tab(lang.tr("Off"), Msg::Remote(Event::Tls(false)), !state.tls)
            ]
            .spacing(4)
            .align_y(Center),
            [
                RemoteSessionTtl::Days7,
                RemoteSessionTtl::Days30,
                RemoteSessionTtl::Days90
            ]
            .into_iter()
            .fold(
                row![note(lang.tr("Session lifetime")), horizontal_space()]
                    .spacing(4)
                    .align_y(Center),
                |r, ttl| r.push(tab(
                    &localized!(lang, "{}d", "{} дн.", ttl.days()),
                    Msg::Remote(Event::Ttl(ttl)),
                    state.ttl == ttl
                ))
            ),
        ]
        .spacing(8);
        if !state.tls || server.is_some_and(|s| s.cert_fingerprint().is_none()) {
            let warning = lang.tr(
                "HTTP does not encrypt chats or protect cookies. Use HTTPS on untrusted networks.",
            );
            options = options.push(text(warning).size(14).color(AMBER));
        }
        options = options.push(
            row![
                note(lang.tr("Port")),
                text_input("", &state.port)
                    .on_input(|s| Msg::Remote(Event::Port(s)))
                    .width(100)
                    .size(14)
                    .padding(8)
                    .style(field_style),
                horizontal_space(),
                action(lang.tr("Apply"), Msg::Remote(Event::Apply))
            ]
            .spacing(12)
            .align_y(Center),
        );
        let mut body = column![card(options)].spacing(16);
        if let Some(server) = server {
            let mut connection = column![title(lang.tr("Connect a device"), 17)].spacing(10);
            if let Some(fp) = server.cert_fingerprint() {
                connection=connection.push(row![
                    note(lang.tr("Certificate fingerprint (SHA-256)")),horizontal_space(),
                    link(lang.tr("Copy"),Msg::Remote(Event::CopyFingerprint))
                ].align_y(Center))
                .push(text(format!("{}\n{}",&fp[..47],&fp[48..])).size(13).font(iced::Font::MONOSPACE))
                .push(note(lang.tr("On first use, compare this fingerprint with the certificate in your browser before accepting it. Stop if they differ.")));
            }
            if server.urls().len() == 1 {
                connection = connection.push(text(server.urls()[0].as_str()).size(15));
            } else {
                connection = connection.push(note(
                    lang.tr("Choose an address reachable from your device."),
                ));
                for (i, url) in server.urls().iter().enumerate() {
                    connection =
                        connection.push(tab(url, Msg::Remote(Event::Address(i)), i == state.index));
                }
            }
            connection = connection
                .push(
                    row![
                        action(lang.tr("Copy Pairing Link"), Msg::Remote(Event::CopyLink)),
                        link(lang.tr("Copy URL"), Msg::Remote(Event::CopyUrl)),
                        link(
                            lang.tr(if state.qr.is_some() {
                                "Hide QR"
                            } else {
                                "Show QR"
                            }),
                            Msg::Remote(Event::ToggleQr)
                        )
                    ]
                    .spacing(6),
                )
                .push(note(lang.tr(
                    "Pairing links expire in 90 seconds. Match the six digits before trusting a device.",
                )));
            if let Some((code, expires)) = &state.qr {
                let seconds = expires
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    .ceil() as u64;
                connection = connection.push(
                    row![
                        badge(
                            localized!(lang, "Expires in {}s", "Діє ще {} с", seconds),
                            AMBER
                        ),
                        link(lang.tr("New QR"), Msg::Remote(Event::NewQr))
                    ]
                    .spacing(10)
                    .align_y(Center),
                );
                let size = (code.width() + 8) as f32 * 4.;
                connection = connection
                    .push(container(surface_canvas(Qr(code.clone()), size)).center_x(Fill));
            }
            use remote_control::DeviceAction;
            let mut devices = server.devices();
            devices.sort_by_key(|d| d.code.is_none());
            let mut list = column![
                title(lang.tr("Trusted devices"), 17),
                note(lang.tr("Only approved browsers can connect. Requests expire in 5 minutes."))
            ]
            .spacing(10);
            if devices.is_empty() {
                list = list.push(note(lang.tr("No paired devices")));
            }
            for device in devices {
                let act = |op| Msg::Remote(Event::Device(device.id, op));
                let mut item = row![
                    text(format!("{} · {}", device.label, device.ip)).size(14),
                    horizontal_space()
                ]
                .align_y(Center)
                .spacing(6);
                if device.key_bound {
                    item = item.push(
                        row![
                            badge(lang.tr("Key-bound"), ACCENT),
                            icon(Icon::Check, ACCENT)
                        ]
                        .spacing(3)
                        .align_y(Center),
                    );
                }
                if let Some(code) = device.code {
                    item = item
                        .push(badge(code, AMBER))
                        .push(action(lang.tr("Trust"), act(DeviceAction::Trust)))
                        .push(danger(lang.tr("Reject"), act(DeviceAction::Reject)));
                } else {
                    item = item.push(danger(lang.tr("Revoke access"), act(DeviceAction::Revoke)));
                }
                let set = |scope| act(DeviceAction::SetScope(scope));
                let modes = row![
                    note(lang.tr("Scope")),
                    tab(
                        lang.tr("Full access"),
                        set(DeviceScope::FullAccess),
                        device.scope == DeviceScope::FullAccess
                    ),
                    tab(
                        lang.tr("Approvals only"),
                        set(DeviceScope::ApprovalsOnly),
                        device.scope == DeviceScope::ApprovalsOnly
                    ),
                    tab(
                        lang.tr("Projects"),
                        set(match &device.scope {
                            DeviceScope::Projects(_) => device.scope.clone(),
                            _ => DeviceScope::Projects(vec![]),
                        }),
                        matches!(device.scope, DeviceScope::Projects(_))
                    )
                ]
                .spacing(4)
                .align_y(Center);
                list = list.push(item).push(modes);
                if let DeviceScope::Projects(ids) = &device.scope {
                    if ids.is_empty() {
                        list = list.push(note(lang.tr("Select projects to grant access.")));
                    }
                    let granted = ids
                        .iter()
                        .copied()
                        .collect::<std::collections::HashSet<_>>();
                    for ws in &self.feed.data.graph.workspaces {
                        let selected = granted.contains(&ws.id);
                        let (glyph, bg, fg) = if selected {
                            (Icon::Check, SELECTED, ACCENT)
                        } else {
                            (Icon::Plus, Color::TRANSPARENT, MUTED)
                        };
                        list = list.push(
                            button(
                                row![icon(glyph, fg), text(ws.name.as_str()).size(14)]
                                    .spacing(7)
                                    .align_y(Center),
                            )
                            .padding([7, 10])
                            .on_press(act(DeviceAction::ToggleProject(ws.id)))
                            .style(move |theme, status| {
                                btn(tint(theme, bg), tint(theme, fg), status)
                            }),
                        );
                    }
                }
            }
            body = body.push(card(connection)).push(card(list)).push(card(
                row![
                    note(lang.tr("Disconnect all devices and invalidate previous pairing links.")),
                    horizontal_space(),
                    danger(lang.tr("Rotate Token"), Msg::Remote(Event::Rotate))
                ]
                .align_y(Center)
                .spacing(8),
            ));
        } else {
            body = body.push(note(lang.tr(
                "Choose a mode and apply it to connect from a browser while Agent Mesh is open.",
            )));
        }
        body.into()
    }
}

struct Qr(Arc<QrCode>);
impl canvas::Program<Msg> for Qr {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        _: &Theme,
        b: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, Size::new(b.x + b.width, b.y + b.height));
        let width = self.0.width();
        let scale = b.width.min(b.height) / (width + 8) as f32;
        frame.fill_rectangle(b.position(), b.size(), Color::WHITE);
        let mut path = canvas::path::Builder::new();
        for y in 0..width {
            for x in 0..width {
                if self.0[(x, y)] == qrcode::Color::Dark {
                    path.rectangle(
                        Point::new(b.x + (x + 4) as f32 * scale, b.y + (y + 4) as f32 * scale),
                        Size::new(scale, scale),
                    );
                }
            }
        }
        frame.fill(&path.build(), Color::BLACK);
        vec![frame.into_geometry()]
    }
}
