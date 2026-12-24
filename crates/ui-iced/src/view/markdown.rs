//! A streaming prefix is a valid CommonMark document. In particular, the
//! parser closes an unfinished fence at EOF, so its last line stays visible.
use super::*;
use iced::widget::{column, rich_text, span};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};

#[derive(Debug, Default)]
struct Paragraph {
    heading: Option<HeadingLevel>,
    marker: Option<String>,
    depth: usize,
    parts: Vec<Run>,
}

#[derive(Debug)]
struct Run {
    value: String,
    font: Font,
}

#[derive(Debug)]
enum Block {
    Text(Paragraph),
    Code { language: String, body: String },
    Rule,
}

fn flush(blocks: &mut Vec<Block>, paragraph: &mut Paragraph) {
    if !paragraph.parts.is_empty() {
        blocks.push(Block::Text(std::mem::take(paragraph)));
    }
}

fn read_code<'a>(
    kind: CodeBlockKind<'a>,
    events: &mut impl Iterator<Item = Event<'a>>,
) -> (String, String) {
    let language = match kind {
        CodeBlockKind::Fenced(info) if !info.trim().is_empty() => info.trim().to_owned(),
        _ => "Code".into(),
    };
    let mut body = String::new();
    for part in events {
        match part {
            Event::Text(text) => body.push_str(&text),
            Event::End(TagEnd::CodeBlock) => break,
            _ => {}
        }
    }
    (language, body)
}

pub(crate) fn code_blocks(input: &str) -> Vec<(String, Arc<str>)> {
    let mut blocks = Vec::new();
    let mut events = Parser::new(input);
    while let Some(event) = events.next() {
        if let Event::Start(Tag::CodeBlock(kind)) = event {
            let (name, body) = read_code(kind, &mut events);
            blocks.push((name, Arc::from(body)));
        }
    }
    blocks
}

fn parse(input: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph = Paragraph::default();
    let mut lists = Vec::new();
    let mut events = Parser::new(input);
    let (mut strong, mut emphasis) = (0usize, 0usize);
    while let Some(event) = events.next() {
        let mut font = Font {
            weight: if strong > 0 || paragraph.heading.is_some() {
                iced::font::Weight::Bold
            } else {
                iced::font::Weight::Normal
            },
            style: if emphasis > 0 {
                iced::font::Style::Italic
            } else {
                iced::font::Style::Normal
            },
            ..Font::DEFAULT
        };
        let value = match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut blocks, &mut paragraph);
                let (language, body) = read_code(kind, &mut events);
                blocks.push(Block::Code { language, body });
                continue;
            }
            Event::Start(Tag::Heading { level, .. }) => {
                paragraph.heading = Some(level);
                continue;
            }
            Event::Start(Tag::List(start)) => {
                flush(&mut blocks, &mut paragraph);
                lists.push(start);
                continue;
            }
            Event::Start(Tag::Item) => {
                paragraph.depth = lists.len().saturating_sub(1);
                paragraph.marker = Some(match lists.last_mut() {
                    Some(Some(n)) => {
                        let label = format!("{n}.");
                        *n = n.saturating_add(1);
                        label
                    }
                    _ => "•".into(),
                });
                continue;
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                continue;
            }
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::HtmlBlock,
            ) => {
                flush(&mut blocks, &mut paragraph);
                paragraph = Paragraph::default();
                continue;
            }
            Event::Start(Tag::Strong) => {
                strong += 1;
                continue;
            }
            Event::End(TagEnd::Strong) => {
                strong = strong.saturating_sub(1);
                continue;
            }
            Event::Start(Tag::Emphasis) => {
                emphasis += 1;
                continue;
            }
            Event::End(TagEnd::Emphasis) => {
                emphasis = emphasis.saturating_sub(1);
                continue;
            }
            Event::Rule => {
                blocks.push(Block::Rule);
                continue;
            }
            Event::Code(code) => {
                font = Font::MONOSPACE;
                code.into_string()
            }
            Event::Text(text) | Event::InlineHtml(text) | Event::Html(text) => text.into_string(),
            Event::SoftBreak | Event::HardBreak => "\n".into(),
            // Keep link destinations readable without opening remote content.
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                let mut label = String::new();
                for part in events.by_ref() {
                    match part {
                        Event::Text(text) | Event::Code(text) => label.push_str(&text),
                        Event::End(TagEnd::Link | TagEnd::Image) => break,
                        _ => {}
                    }
                }
                if label.is_empty() || label == dest_url.as_ref() {
                    dest_url.into_string()
                } else {
                    format!("{label} ({dest_url})")
                }
            }
            _ => continue,
        };
        paragraph.parts.push(Run { value, font });
    }
    flush(&mut blocks, &mut paragraph);
    blocks
}

fn card(lang: UiLanguage, language: String, body: String) -> Ui<'static> {
    let copy = button(
        row![icon(Icon::Copy, MUTED), text(lang.tr("Copy")).size(13)]
            .align_y(Center)
            .spacing(5),
    )
    .style(|_, s| btn(Color::TRANSPARENT, MUTED, s))
    .padding([4, 7])
    .on_press(Msg::CopyCode(body.as_str().into()));
    let header = row![
        text(short(
            if language == "Code" {
                lang.tr("Code")
            } else {
                &language
            },
            30
        ))
        .color(MUTED)
        .size(13),
        horizontal_space(),
        copy
    ]
    .align_y(Center)
    .padding([5, 12]);
    let code = text(body)
        .font(Font::MONOSPACE)
        .size(14)
        .line_height(text::LineHeight::Relative(1.45))
        .shaping(text::Shaping::Advanced)
        .wrapping(text::Wrapping::None);
    let lines = scrollable(container(code).padding([10, 15]))
        .width(Fill)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::default().width(4).scroller_width(4),
        ));
    container(column![header, iced::widget::horizontal_rule(1), lines])
        .style(|_| panel(PANEL))
        .width(Fill)
        .into()
}

pub(super) fn render(lang: UiLanguage, input: &str) -> Ui<'static> {
    let mut body = column![].spacing(9).width(Fill);
    for block in parse(input) {
        let element: Ui<'static> = match block {
            Block::Rule => iced::widget::horizontal_rule(8).into(),
            Block::Code { language, body } => card(lang, language, body),
            Block::Text(p) => {
                let size = match p.heading {
                    Some(HeadingLevel::H1) => 23,
                    Some(HeadingLevel::H2) => 20,
                    Some(_) => 17,
                    None => 15,
                };
                let spans: Vec<text::Span<'static, Msg>> = p
                    .parts
                    .into_iter()
                    .map(|r| {
                        if r.font == Font::MONOSPACE {
                            span(r.value)
                                .font(r.font)
                                .size(14)
                                .background(RAISED)
                                .border(Border::default().rounded(4))
                                .padding([1, 3])
                        } else {
                            span(r.value).font(r.font)
                        }
                    })
                    .collect();
                let line = rich_text(spans)
                    .size(size)
                    .width(Fill)
                    .line_height(text::LineHeight::Relative(1.5))
                    .wrapping(text::Wrapping::WordOrGlyph);
                if let Some(marker) = p.marker {
                    row![
                        text(marker)
                            .size(15)
                            .color(MUTED)
                            .line_height(text::LineHeight::Relative(1.5)),
                        line
                    ]
                    .padding(iced::Padding::default().left(6. + 16. * p.depth.min(5) as f32))
                    .spacing(10)
                    .into()
                } else {
                    line.into()
                }
            }
        };
        body = body.push(element);
    }
    body.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_inline_styles_and_lists() {
        let blocks = parse("# Звіт 🌍\n\n- **важливо** і *текст*\n* `let і`\n\n1. перше\n2. друге");
        let rows: Vec<_> = blocks
            .iter()
            .filter_map(|b| {
                if let Block::Text(p) = b {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].heading, Some(HeadingLevel::H1));
        assert_eq!(rows[0].parts[0].value, "Звіт 🌍");
        assert_eq!(rows[1].parts[0].font.weight, iced::font::Weight::Bold);
        assert!(rows[1]
            .parts
            .iter()
            .any(|r| r.font.style == iced::font::Style::Italic));
        assert_eq!(rows[2].parts[0].font, Font::MONOSPACE);
        assert_eq!(rows[4].marker.as_deref(), Some("2."));
    }

    #[test]
    fn each_fence_preserves_its_own_code_including_unclosed_utf8_tail() {
        let blocks =
            parse("До\n\n~~~rust\n  let x = 1;\n~~~\n\nМіж\n\n```py\nprint('ї')\n# ще пишу 🌍");
        assert!(
            matches!(&blocks[..], [Block::Text(_),Block::Code{language:a,body:x},Block::Text(_),Block::Code{language:b,body:y}]
            if a=="rust" && x=="  let x = 1;\n" && b=="py" && y=="print('ї')\n# ще пишу 🌍")
        );
    }
}
