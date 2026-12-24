use super::*;
use crate::limits::{Input, Limits, Source};
use iced::widget::{column, progress_bar};
use providers::usage::{Remaining, Usage};

impl Limits {
    pub fn indicators(&self) -> Ui<'static> {
        let mut indicators = row![].spacing(4);
        for (source, entry) in self.sources() {
            let percent = entry.fraction();
            let value = match percent {
                Some(p) if p > 0. && p < 0.01 => "<1%".into(),
                Some(p) => format!("{:.0}%", p * 100.),
                None if entry.loading() => "…".into(),
                None => "—".into(),
            };
            let color = match percent {
                Some(p) if p <= 0.15 => AMBER,
                Some(_) => TEXT,
                None => MUTED,
            };
            let meter = row![
                canvas(Gauge(percent)).width(20).height(20),
                text(value).size(14).color(color)
            ]
            .align_y(Center)
            .spacing(3);
            let label = column![text(source.name()).size(12).color(MUTED), meter]
                .align_x(Center)
                .spacing(2);
            indicators = indicators.push(
                button(container(label).center_x(Fill))
                    .padding([5, 2])
                    .width(Fill)
                    .on_press(Msg::Limits(Input::Open(source)))
                    .style(|_, s| btn(PANEL, TEXT, s)),
            );
        }
        indicators.into()
    }
}

struct Gauge(Option<f32>);
impl canvas::Program<Msg> for Gauge {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        _: &Theme,
        b: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(renderer, Size::new(b.width + b.x, b.height + b.y));
        let center = Point::new(10., 10.);
        let stroke = canvas::Stroke::default().with_width(2.);
        f.stroke(
            &canvas::Path::circle(center, 7.),
            stroke.with_color(color!(0x53565e)),
        );
        let fraction = self.0.unwrap_or_default();
        if fraction > 0. {
            let start = -std::f32::consts::FRAC_PI_2;
            let arc = canvas::Path::new(|p| {
                p.arc(canvas::path::Arc {
                    center,
                    radius: 7.,
                    start_angle: iced::Radians(start),
                    end_angle: iced::Radians(start + fraction * std::f32::consts::TAU),
                })
            });
            f.stroke(
                &arc,
                stroke.with_color(if fraction < 0.15 { AMBER } else { ACCENT }),
            );
        }
        f.fill(&canvas::Path::circle(center, 2.), MUTED);
        vec![f.into_geometry()]
    }
}

pub fn subscription() -> Subscription<Msg> {
    iced::event::listen_with(|event, _, _| match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        })
        | iced::Event::Window(iced::window::Event::Unfocused) => Some(Msg::Limits(Input::Close)),
        _ => None,
    })
}

fn summary(report: &Usage, source: Source) -> Ui<'static> {
    let mut body = column![].spacing(12);
    if let Some(plan) = &report.plan {
        body = body.push(row![
            note("Plan"),
            horizontal_space(),
            title(short(plan, 24), 14)
        ]);
    }
    for limit in &report.limits {
        let label = match limit.left {
            Remaining::Percent(p) => format!("{p:.1}% left").replace(".0%", "%"),
            Remaining::Count(left, Some(total)) => format!("{left} / {total} left"),
            Remaining::Count(left, None) => format!("{left} left"),
        };
        body = body.push(
            row![
                text(limit.label.to_owned()).size(14).width(Fill),
                title(label, 14)
            ]
            .spacing(8)
            .align_y(Center),
        );
        if let Some(value) = limit.left.fraction() {
            body = body.push(progress_bar(0.0..=1.0, value).height(5).style(move |_| {
                progress_bar::Style {
                    background: LINE.into(),
                    bar: if value <= 0.15 { AMBER } else { ACCENT }.into(),
                    border: Border::default().rounded(3),
                }
            }));
        }
        if let Some(reset) = &limit.reset {
            body = body.push(note(format!("Resets {reset}")));
        }
    }
    if let Some(credits) = report.credits {
        body = body.push(row![
            note("Credits"),
            horizontal_space(),
            title(format!("{credits}"), 14)
        ]);
    }
    if report.limits.is_empty() {
        let reason = match source {
            Source::Claude => "No quota reported yet. Claude Code may send limits during a reply.",
            _ => "This connection did not report remaining limits.",
        };
        body = body.push(note(reason));
    }
    body.into()
}

pub(super) fn popup<'a>(limits: &Limits, source: Source, base: impl Into<Ui<'a>>) -> Ui<'a> {
    let dismiss = iced::widget::mouse_area(iced::widget::Space::new(Fill, Fill))
        .on_press(Msg::Limits(Input::Close))
        .on_right_press(Msg::Limits(Input::Close));
    let mut body = column![row![
        title("Usage limits", 16),
        horizontal_space(),
        icon_button(Icon::Close, "Close", Msg::Limits(Input::Close))
    ]
    .align_y(Center)]
    .spacing(12);
    let mut tabs = row![].spacing(5);
    let mut selected = None;
    for (choice, entry) in limits.sources() {
        if choice == source {
            selected = Some(entry);
        }
        tabs = tabs.push(tab(
            choice.name(),
            Msg::Limits(Input::Open(choice)),
            choice == source,
        ));
    }
    let Some(entry) = selected else {
        return base.into();
    };
    body = body.push(tabs).push(iced::widget::horizontal_rule(1));
    if source == Source::Codex {
        body = body.push(note(
            "Uses the account signed in to Codex on this computer.",
        ));
    }
    if entry.loading() {
        body = body.push(note("Checking limits…"));
    }
    body = match &entry.result {
        None => body,
        Some(Err(message)) => body.push(text(*message).size(14).color(AMBER)),
        Some(Ok(report)) => body.push(
            container(scrollable(
                container(summary(report, source)).padding(iced::Padding::default().right(9)),
            ))
            .max_height(265),
        ),
    };
    let mut actions = row![
        link(
            if source == Source::Antigravity {
                "Plans & usage"
            } else {
                "Manage usage"
            },
            Msg::Limits(Input::Manage)
        ),
        horizontal_space()
    ]
    .align_y(Center);
    if !entry.loading() {
        actions = actions.push(soft("Refresh", Msg::Limits(Input::Refresh)));
    }
    let menu = container(body.push(iced::widget::horizontal_rule(1)).push(actions))
        .padding(14)
        .width(330)
        .style(|_| super::panel(PANEL));
    stack![
        backdrop::behind_menu(base),
        dismiss,
        container(opaque(menu))
            .align_bottom(Fill)
            .padding(iced::Padding::default().left(12).bottom(68))
    ]
    .into()
}
