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
            let track = progress_bar(0.0..=1.0, percent.unwrap_or_default())
                .girth(3)
                .style(move |theme: &Theme| progress_bar::Style {
                    background: LINE.into(),
                    bar: if color == AMBER {
                        AMBER
                    } else {
                        theme.palette().primary
                    }
                    .into(),
                    border: Border::default().rounded(2),
                });
            let label = column![
                text(source.name()).size(12).color(MUTED),
                text(value).size(13).color(color),
                track
            ]
            .spacing(3);
            indicators = indicators.push(
                button(container(label).center_x(Fill))
                    .padding([6, 8])
                    .width(Fill)
                    .on_press(Msg::Limits(Input::Open(source)))
                    .style(|_, s| btn(PANEL, TEXT, s)),
            );
        }
        indicators.into()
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

// Quota windows can be prefixed by a provider's own model group. Preserve
// that name verbatim and localize only the period reported by the client.
fn window_label(lang: UiLanguage, raw: &str) -> String {
    if lang == UiLanguage::English {
        return raw.to_owned();
    }
    let (group, window) = raw
        .rsplit_once(" / ")
        .map_or((None, raw), |(name, period)| (Some(name), period));
    let (period, model) = window
        .split_once(" · ")
        .map_or((window, None), |(p, m)| (p, Some(m)));
    let localized = match period {
        "Weekly" => "Тижневий ліміт".into(),
        "Daily" => "Добовий ліміт".into(),
        "Monthly" => "Місячний ліміт".into(),
        "Primary" => "Основний ліміт".into(),
        "Secondary" => "Додатковий ліміт".into(),
        _ => duration_uk(period).unwrap_or_else(|| period.to_owned()),
    };
    let mut label = String::new();
    if let Some(name) = group {
        label.push_str(name);
        label.push_str(" / ");
    }
    label.push_str(&localized);
    if let Some(name) = model {
        label.push_str(" · ");
        label.push_str(name);
    }
    label
}

fn duration_uk(value: &str) -> Option<String> {
    let mut parts = value.split_ascii_whitespace();
    let mut result = String::new();
    while let Some(part) = parts.next() {
        let digits = part.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let (number, suffix) = part.split_at(digits);
        let unit = if suffix.is_empty() {
            parts.next()?
        } else {
            suffix
        };
        let uk = match unit {
            "d" | "day" | "days" => "дн.",
            "h" | "hour" | "hours" => "год",
            "m" | "min" | "minute" | "minutes" => "хв",
            "s" | "sec" | "second" | "seconds" => "с",
            _ => return None,
        };
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(number);
        result.push(' ');
        result.push_str(uk);
    }
    (!result.is_empty()).then_some(result)
}

fn reset_label(lang: UiLanguage, reset: &str) -> String {
    match lang {
        UiLanguage::English => format!("Resets {reset}"),
        UiLanguage::Ukrainian if reset == "now" => "Оновлення зараз".into(),
        UiLanguage::Ukrainian => match duration_uk(reset.strip_prefix("in ").unwrap_or(reset)) {
            Some(duration) => format!("Оновлення через {duration}"),
            None => format!("Оновлення · {reset}"),
        },
    }
}

pub(super) fn summary(lang: UiLanguage, report: &Usage, source: Source) -> Ui<'static> {
    let mut body = column![].spacing(12);
    if let Some(plan) = &report.plan {
        body = body.push(row![
            note(lang.tr("Plan")),
            horizontal_space(),
            title(short(plan, 24), 14)
        ]);
    }
    for limit in &report.limits {
        let label = match limit.left {
            Remaining::Percent(p) => {
                let value =
                    localized!(lang, "{p:.1}% left", "Залишилось {p:.1}%").replace(".0%", "%");
                if lang == UiLanguage::Ukrainian {
                    value.replace('.', ",")
                } else {
                    value
                }
            }
            Remaining::Count(left, Some(total)) => {
                localized!(lang, "{left} / {total} left", "Залишилось {left} з {total}")
            }
            Remaining::Count(left, None) => localized!(lang, "{left} left", "Залишилось {left}"),
        };
        body = body.push(
            row![
                text(window_label(lang, &limit.label)).size(14).width(Fill),
                title(label, 14)
            ]
            .spacing(8)
            .align_y(Center),
        );
        if let Some(value) = limit.left.fraction() {
            body = body.push(progress_bar(0.0..=1.0, value).girth(5).style(
                move |theme: &Theme| {
                    progress_bar::Style {
                        background: LINE.into(),
                        bar: if value <= 0.15 {
                            AMBER
                        } else {
                            theme.palette().primary
                        }
                        .into(),
                        border: Border::default().rounded(3),
                    }
                },
            ));
        }
        if let Some(reset) = &limit.reset {
            body = body.push(note(reset_label(lang, reset)));
        }
    }
    if let Some(credits) = report.credits {
        body = body.push(row![
            note(lang.tr("Credits")),
            horizontal_space(),
            title(format!("{credits}"), 14)
        ]);
    }
    if report.limits.is_empty() {
        let reason = match source {
            Source::Claude => {
                lang.tr("No quota reported yet. Claude Code may send limits during a reply.")
            }
            _ => lang.tr("This connection did not report remaining limits."),
        };
        body = body.push(note(reason));
    }
    body.into()
}

pub(super) fn popup<'a>(
    lang: UiLanguage,
    limits: &Limits,
    source: Source,
    base: impl Into<Ui<'a>>,
) -> Ui<'a> {
    let dismiss = iced::widget::mouse_area(iced::widget::Space::new().width(Fill).height(Fill))
        .on_press(Msg::Limits(Input::Close))
        .on_right_press(Msg::Limits(Input::Close));
    let mut body = column![row![
        title(lang.tr("Usage limits"), 16),
        horizontal_space(),
        icon_button(Icon::Close, lang.tr("Close"), Msg::Limits(Input::Close))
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
    body = body.push(tabs).push(iced::widget::rule::horizontal(1));
    if source == Source::Codex {
        body = body.push(note(
            lang.tr("Uses the account signed in to Codex on this computer."),
        ));
    }
    if entry.loading() {
        body = body.push(note(lang.tr("Checking limits…")));
    }
    body = match &entry.result {
        None => body,
        Some(Err(message)) => body.push(text(lang.tr(message)).size(14).color(AMBER)),
        Some(Ok(report)) => body.push(
            container(scrollable(
                container(summary(lang, report, source)).padding(iced::Padding::default().right(9)),
            ))
            .max_height(265),
        ),
    };
    let mut actions = row![
        link(
            if source == Source::Antigravity {
                lang.tr("Plans & usage")
            } else {
                lang.tr("Manage usage")
            },
            Msg::Limits(Input::Manage)
        ),
        horizontal_space()
    ]
    .align_y(Center);
    if !entry.loading() {
        actions = actions.push(soft(lang.tr("Refresh"), Msg::Limits(Input::Refresh)));
    }
    let menu = container(body.push(iced::widget::rule::horizontal(1)).push(actions))
        .padding(14)
        .width(330)
        .style(|_| super::panel(PANEL));
    stack![
        backdrop::behind_menu(base),
        dismiss,
        container(opaque(menu))
            .align_bottom(Fill)
            .padding(iced::Padding::default().left(60).bottom(74))
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_periods_preserve_models_and_external_dates() {
        let uk = UiLanguage::Ukrainian;
        assert_eq!(
            window_label(uk, "Gemini Pro / 5 hours"),
            "Gemini Pro / 5 год"
        );
        assert_eq!(
            window_label(uk, "Weekly · Sonnet"),
            "Тижневий ліміт · Sonnet"
        );
        assert_eq!(window_label(uk, "Gemini Flash"), "Gemini Flash");
        assert_eq!(reset_label(uk, "23m"), "Оновлення через 23 хв");
        assert_eq!(reset_label(uk, "12:30 UTC"), "Оновлення · 12:30 UTC");
        assert_eq!(reset_label(UiLanguage::English, "in 23m"), "Resets in 23m");
    }
}
