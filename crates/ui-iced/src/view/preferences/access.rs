use super::*;
use crate::remote::{Input as Event, Scope};
use iced::widget::column;
use qrcode::QrCode;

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
            scope(Scope::Network, "Local Network & Tailscale (LAN)"),
        ]
        .spacing(8);
        if state.scope == Scope::Network
            || matches!(
                self.settings.values.remote_control.mode,
                RemoteAccessMode::Lan { .. }
            )
        {
            let warning = lang.tr("HTTP is unencrypted on all interfaces. Use a trusted LAN or a private VPN and restrict access with your firewall.");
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
                    "Scan the QR code, then verify the six digits below before granting access to all chats.",
                )));
            if let Some(code) = &state.qr {
                let size = (code.width() + 8) as f32 * 4.;
                connection = connection
                    .push(container(surface_canvas(Qr(code.clone()), size)).center_x(Fill));
            }
            use remote_control::DeviceAction;
            let mut devices = server.devices();
            devices.sort_by_key(|d| d.code.is_none());
            let mut list=column![title(lang.tr("Trusted devices"),17),note(lang.tr("Only approved browsers can connect. Requests expire in 5 minutes. Trust lasts 90 days."))].spacing(10);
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
                if let Some(code) = device.code {
                    item = item
                        .push(badge(code, AMBER))
                        .push(action(lang.tr("Trust"), act(DeviceAction::Trust)))
                        .push(danger(lang.tr("Reject"), act(DeviceAction::Reject)));
                } else {
                    item = item.push(danger(lang.tr("Revoke access"), act(DeviceAction::Revoke)));
                }
                list = list.push(item);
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
