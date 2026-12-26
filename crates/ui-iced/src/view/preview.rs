use super::*;
use artifact::{Content, Input, Preview, Source};
use iced::widget::{column, mouse_area, Space};

// Limit shaping work on large documents. Copy and Save always use the full content.
const PAGE: usize = 12 * 1024;
fn page(value: &str, index: usize) -> (&str, usize, usize) {
    let count = value.len().div_ceil(PAGE).max(1);
    let page = index.min(count - 1);
    let from = value.floor_char_boundary(page * PAGE);
    let to = value.floor_char_boundary(((page + 1) * PAGE).min(value.len()));
    (&value[from..to], page, count)
}

pub(super) fn overlay<'a>(
    lang: UiLanguage,
    p: &'a Preview,
    base: impl Into<Ui<'a>>,
    saving: bool,
) -> Ui<'a> {
    let code = matches!(p.source, Source::Code { .. });
    let name = p.source.filename();
    let kind = match &p.source {
        Source::Tool(..) => lang.tr("Tool Outputs").into(),
        Source::Code { label, .. } if label == "Code" => lang.tr("Code").to_owned(),
        Source::Code { label, .. } => {
            localized!(lang, "Code  ·  {}", "Код  ·  {}", short(label, 34))
        }
        Source::File { .. }
            if name.to_lowercase().ends_with(".pdf") || name.to_lowercase().ends_with(".docx") =>
        {
            lang.tr("Document  ·  Extracted text").into()
        }
        _ => lang.tr("Document").into(),
    };
    let header = row![
        badge(kind, if code { MANUAL } else { ACCENT }),
        title(short(&name, 42), 17),
        horizontal_space(),
        icon_button(Icon::Close, lang.tr("Close · Esc"), Msg::Close)
    ]
    .spacing(12)
    .align_y(Center);
    let mut bar = row![].spacing(9).align_y(Center);
    let body: Ui<'_> = match &p.content {
        Content::Loading => container(note(lang.tr("Opening document…")))
            .center(Fill)
            .into(),
        Content::Unavailable(reason) => {
            bar = bar
                .push(horizontal_space())
                .push(soft(lang.tr("Copy name"), Msg::CopyCode(Arc::from(name))));
            container(note(lang.notice(reason)))
                .padding(28)
                .center(Fill)
                .into()
        }
        Content::Text(full) => {
            let (value, index, count) = page(full, p.page);
            if count > 1 {
                if index > 0 {
                    bar = bar.push(soft(
                        lang.tr("Previous"),
                        Msg::Artifact(Input::Page(index - 1)),
                    ));
                }
                bar = bar.push(note(format!("{} / {count}", index + 1)));
                if index + 1 < count {
                    bar = bar.push(soft(lang.tr("Next"), Msg::Artifact(Input::Page(index + 1))));
                }
            } else {
                let len = full.lines().count();
                bar = bar.push(note(match lang {
                    UiLanguage::English => {
                        format!("{len} {}", if len == 1 { "line" } else { "lines" })
                    }
                    UiLanguage::Ukrainian => format!("Рядків: {len}"),
                }));
            }
            bar = bar.push(horizontal_space());
            if let Some((value, failed)) = &p.status {
                bar = bar.push(
                    text(short(&lang.notice(value), 34))
                        .size(13)
                        .color(if *failed { RED } else { ACCENT }),
                );
            }
            bar = bar.push(soft(
                if code {
                    lang.tr("Copy code")
                } else {
                    lang.tr("Copy text")
                },
                Msg::CopyCode(Arc::clone(full)),
            ));
            bar = bar.push(action(
                if saving {
                    lang.tr("Saving…")
                } else {
                    lang.tr("Save as…")
                },
                Msg::Artifact(Input::Save(p.source.clone())),
            ));
            let block = text(value)
                .font(if code { Font::MONOSPACE } else { Font::DEFAULT })
                .size(if code { 15 } else { 16 })
                .width(Fill)
                .line_height(text::LineHeight::Relative(1.55))
                .shaping(text::Shaping::Advanced)
                .wrapping(text::Wrapping::WordOrGlyph);
            scrollable(container(block).width(Fill).padding(22))
                .id(iced::widget::Id::new("artifact-body"))
                .height(Fill)
                .into()
        }
    };
    let editor = container(body)
        .height(Fill)
        .width(Fill)
        .style(|_| surface(BG, 9.));
    let dialog = container(column![header, editor, bar].spacing(16))
        .padding(20)
        .width(820)
        .height(560)
        .style(|_| panel(PANEL));
    let dismiss = mouse_area(
        container(Space::new().width(Fill).height(Fill))
            .style(|_| surface(Color { a: 0.74, ..BG }, 0.)),
    )
    .on_press(Msg::Close);
    stack![
        backdrop::behind_menu(base),
        dismiss,
        container(opaque(dialog)).center(Fill)
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pages_preserve_split_unicode() {
        let raw = format!("{}🌍\nї", "x".repeat(PAGE - 1));
        let (first, _, count) = page(&raw, 0);
        assert_eq!(count, 2);
        let (last, _, _) = page(&raw, 1);
        assert_eq!(format!("{first}{last}"), raw);
    }
}
