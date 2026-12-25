//! Markdown blocks own their inline data. Rebuilding an Iced view only
//! shares the buffers; parsing, shaping and highlighting have separate lifetimes.
use super::selectable::{formula, selectable, Join, Rich, Run};
use super::*;
use iced::widget::column;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::cell::RefCell;

fn parser(input: &str) -> Parser<'_> {
    Parser::new_ext(
        input,
        Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_MATH,
    )
}

#[derive(Default)]
struct Paragraph {
    heading: Option<HeadingLevel>,
    marker: Option<String>,
    label: Option<Arc<Rich>>,
    depth: usize,
    parts: Vec<Run>,
    inline: Vec<Inline>,
}
enum Inline {
    Text(Arc<Rich>),
    Math(Arc<Rich>, math::Expr),
}
impl Paragraph {
    fn finish_text(&mut self) {
        if !self.parts.is_empty() {
            self.inline
                .push(Inline::Text(Rich::new(std::mem::take(&mut self.parts))));
        }
    }
    fn finish(&mut self) -> Self {
        self.finish_text();
        self.label = self.marker.as_ref().map(|marker| {
            Rich::new(vec![Run {
                color: Some(if marker == "☑" { ACCENT } else { MUTED }),
                ..Run::plain(marker.clone())
            }])
        });
        std::mem::take(self)
    }
}

#[derive(Default)]
struct Table {
    alignment: Vec<Alignment>,
    rows: Vec<Vec<Paragraph>>,
    widths: Vec<f32>,
}
impl Table {
    fn measure(&mut self) {
        let mut widths = vec![92_f32; self.alignment.len()];
        for row in &self.rows {
            for (w, p) in widths.iter_mut().zip(row) {
                let len: usize = p
                    .inline
                    .iter()
                    .map(|part| match part {
                        Inline::Text(r) => r.parts.iter().map(|s| s.value.chars().count()).sum(),
                        Inline::Math(..) => 16,
                    })
                    .sum();
                *w = w.max((len as f32 * 8.5 + 26.).min(320.));
            }
        }
        self.widths = widths;
    }
}

enum Block {
    Text(Paragraph),
    Code {
        language: String,
        body: Arc<str>,
        highlighted: Arc<Rich>,
    },
    Math {
        source: Arc<str>,
        expr: math::Expr,
        latex: Arc<Rich>,
    },
    Quote(Vec<Block>),
    Table(Table),
    Rule,
}

fn flush(blocks: &mut Vec<Block>, p: &mut Paragraph) {
    if !p.parts.is_empty() || !p.inline.is_empty() || p.marker.is_some() {
        blocks.push(Block::Text(p.finish()));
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
    let input = math::normalize(input);
    let mut events = parser(&input);
    let mut blocks = Vec::new();
    const MAX_QUOTE_DEPTH: usize = 16;
    let mut quotes = Vec::new();
    let mut depth = 0;
    let mut lists = Vec::new();
    let mut links = Vec::new();
    let mut table = Table::default();
    let mut p = Paragraph::default();
    let (mut bold, mut italic, mut strike) = (0usize, 0usize, 0usize);
    let mut head = false;
    while let Some(event) = events.next() {
        let mut code = false;
        let value = match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                flush(&mut blocks, &mut p);
                let (language, body) = read_code(kind, &mut events);
                let highlighted = syntax::highlight(&language, &body);
                blocks.push(Block::Code {
                    language,
                    body: body.into(),
                    highlighted,
                });
                continue;
            }
            Event::Start(Tag::BlockQuote(_)) => {
                flush(&mut blocks, &mut p);
                depth += 1;
                if depth <= MAX_QUOTE_DEPTH {
                    quotes.push(std::mem::take(&mut blocks));
                }
                continue;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut blocks, &mut p);
                depth -= 1;
                if depth >= MAX_QUOTE_DEPTH {
                    continue;
                }
                let inner = std::mem::replace(&mut blocks, quotes.pop().unwrap_or_default());
                blocks.push(Block::Quote(inner));
                continue;
            }
            Event::Start(Tag::Table(alignment)) => {
                flush(&mut blocks, &mut p);
                table.alignment = alignment;
                continue;
            }
            Event::Start(Tag::TableHead | Tag::TableRow) => {
                head = table.rows.is_empty();
                table.rows.push(Vec::new());
                continue;
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(row) = table.rows.last_mut() {
                    if p.parts.is_empty() && p.inline.is_empty() {
                        p.inline.push(Inline::Text(Rich::plain("")));
                    }
                    row.push(p.finish());
                }
                continue;
            }
            Event::End(TagEnd::Table) => {
                head = false;
                table.measure();
                blocks.push(Block::Table(std::mem::take(&mut table)));
                continue;
            }
            Event::Start(Tag::Heading { level, .. }) => {
                p.heading = Some(level);
                continue;
            }
            Event::Start(Tag::List(n)) => {
                flush(&mut blocks, &mut p);
                lists.push(n);
                continue;
            }
            Event::Start(Tag::Item) => {
                p.marker = Some(match lists.last_mut() {
                    Some(Some(n)) => {
                        let s = format!("{n}.");
                        *n = n.saturating_add(1);
                        s
                    }
                    _ => "•".into(),
                });
                continue;
            }
            Event::TaskListMarker(done) => {
                p.marker = Some(if done { "☑" } else { "☐" }.into());
                continue;
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
                continue;
            }
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::HtmlBlock,
            ) => {
                flush(&mut blocks, &mut p);
                continue;
            }
            Event::Start(Tag::Strong) => {
                bold += 1;
                continue;
            }
            Event::Start(Tag::Emphasis) => {
                italic += 1;
                continue;
            }
            Event::Start(Tag::Strikethrough) => {
                strike += 1;
                continue;
            }
            Event::End(TagEnd::Strong) => {
                bold = bold.saturating_sub(1);
                continue;
            }
            Event::End(TagEnd::Emphasis) => {
                italic = italic.saturating_sub(1);
                continue;
            }
            Event::End(TagEnd::Strikethrough) => {
                strike = strike.saturating_sub(1);
                continue;
            }
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                links.push((dest_url, p.parts.len()));
                continue;
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                let Some((url, start)) = links.pop() else {
                    continue;
                };
                if p.parts.len() == start + 1 && p.parts[start].value == url.as_ref() {
                    continue;
                }
                if p.parts.len() == start {
                    url.into_string()
                } else {
                    format!(" ({url})")
                }
            }
            Event::InlineMath(s) => {
                p.finish_text();
                p.inline.push(Inline::Math(
                    Rich::plain(&format!("${s}$")),
                    math::parse(&s),
                ));
                continue;
            }
            Event::DisplayMath(s) if table.alignment.is_empty() => {
                flush(&mut blocks, &mut p);
                blocks.push(Block::Math {
                    expr: math::parse(&s),
                    latex: Rich::plain(&format!("$${s}$$")),
                    source: s.into_string().into(),
                });
                continue;
            }
            Event::Rule => {
                flush(&mut blocks, &mut p);
                blocks.push(Block::Rule);
                continue;
            }
            Event::Code(s) => {
                code = true;
                s.into_string()
            }
            Event::Text(s) | Event::Html(s) | Event::InlineHtml(s) | Event::DisplayMath(s) => {
                s.into_string()
            }
            Event::SoftBreak | Event::HardBreak => "\n".into(),
            _ => continue,
        };
        p.depth = lists.len().saturating_sub(1);
        let mut font = if code { Font::MONOSPACE } else { Font::DEFAULT };
        if head || bold > 0 || p.heading.is_some() {
            font.weight = iced::font::Weight::Bold;
        }
        if italic > 0 {
            font.style = iced::font::Style::Italic;
        }
        p.parts.push(Run {
            font,
            strike: strike > 0,
            inline_code: code,
            color: (!links.is_empty()).then_some(MANUAL),
            value,
        });
    }
    flush(&mut blocks, &mut p);
    blocks
}

fn horizontal(content: impl Into<Ui<'static>>) -> Ui<'static> {
    scrollable(content)
        .width(Fill)
        .direction(scrollable::Direction::Horizontal(
            scrollable::Scrollbar::default().width(4).scroller_width(4),
        ))
        .into()
}

fn copy(label: &str, value: &Arc<str>) -> Ui<'static> {
    button(
        row![
            icon(Icon::Copy, MUTED),
            text(label.to_owned())
                .size(13)
                .shaping(text::Shaping::Advanced)
        ]
        .align_y(Center)
        .spacing(5),
    )
    .style(|_, s| btn(Color::TRANSPARENT, MUTED, s))
    .padding([4, 7])
    .on_press(Msg::CopyCode(Arc::clone(value)))
    .into()
}

fn paragraph(p: &Paragraph, join: Join) -> Ui<'static> {
    let size = match p.heading {
        Some(HeadingLevel::H1) => 23,
        Some(HeadingLevel::H2) => 20,
        Some(_) => 17,
        None => 15,
    };
    let part = |(i, piece): (usize, &Inline)| {
        let join = if i > 0 {
            Join::Inline
        } else if p.label.is_some() {
            Join::Space
        } else {
            join
        };
        match piece {
            Inline::Text(r) => selectable(r, size, join),
            Inline::Math(source, expr) => formula(source, math::render(expr, size), join),
        }
    };
    let content: Ui<'static> = match &p.inline[..] {
        [one] => part((0, one)),
        many => iced::widget::row(many.iter().enumerate().map(part))
            .align_y(Center)
            .wrap()
            .into(),
    };
    if let Some(marker) = &p.label {
        row![selectable(marker, 15, Join::Item(p.depth)), content]
            .padding(iced::Padding::default().left(6. + 16. * p.depth.min(8) as f32))
            .spacing(10)
            .into()
    } else {
        content
    }
}
fn table_view(table: &Table) -> Ui<'static> {
    let widths = &table.widths;
    let mut grid = column![].spacing(1);
    for (i, row) in table.rows.iter().enumerate() {
        let bg = if i == 0 {
            RAISED
        } else if i % 2 == 0 {
            PANEL
        } else {
            SIDE
        };
        let cells = row
            .iter()
            .zip(widths)
            .zip(&table.alignment)
            .enumerate()
            .map(|(j, ((p, w), align))| {
                let align = match align {
                    Alignment::Center => iced::alignment::Horizontal::Center,
                    Alignment::Right => iced::alignment::Horizontal::Right,
                    _ => iced::alignment::Horizontal::Left,
                };
                let join = if j > 0 {
                    Join::Cell
                } else if i > 0 {
                    Join::Line
                } else {
                    Join::Block
                };
                container(paragraph(p, join))
                    .width(*w)
                    .align_x(align)
                    .padding([8, 10])
                    .into()
            });
        let mut dividers = iced::widget::Row::new();
        for w in widths.iter().take(widths.len().saturating_sub(1)) {
            dividers = dividers
                .push(iced::widget::Space::new().width(*w - 1.))
                .push(
                    container(iced::widget::Space::new().width(1).height(Fill))
                        .style(|_| surface(LINE, 0.)),
                );
        }
        grid = grid.push(stack![
            container(iced::widget::row(cells)).style(move |_| surface(bg, 0.)),
            dividers.height(Fill)
        ]);
    }
    horizontal(container(grid).padding(1).style(|_| surface(LINE, 0.)))
}

fn render(lang: UiLanguage, blocks: &[Block]) -> Ui<'static> {
    let mut body = column![].spacing(9).width(Fill);
    for block in blocks {
        let item: Ui<'static> = match block {
            Block::Rule => iced::widget::rule::horizontal(8).into(),
            Block::Text(p) => paragraph(p, Join::Block),
            Block::Code {
                language,
                body,
                highlighted,
            } => {
                let header = row![
                    text(short(
                        if language == "Code" {
                            lang.tr("Code")
                        } else {
                            language
                        },
                        30
                    ))
                    .color(MUTED)
                    .size(13)
                    .shaping(text::Shaping::Advanced),
                    horizontal_space(),
                    copy(lang.tr("Copy"), body)
                ]
                .align_y(Center)
                .padding([5, 12]);
                let lines = horizontal(
                    container(selectable(highlighted, 14, Join::Block)).padding([10, 15]),
                );
                container(column![header, iced::widget::rule::horizontal(1), lines])
                    .style(|_| panel(PANEL))
                    .width(Fill)
                    .into()
            }
            Block::Quote(inner) => stack![
                container(render(lang, inner)).padding(iced::Padding::ZERO.left(15)),
                container(iced::widget::Space::new().width(3).height(Fill))
                    .style(|_| surface(MUTED, 1.))
            ]
            .into(),
            Block::Table(table) => table_view(table),
            Block::Math {
                source,
                expr,
                latex,
            } => {
                let value = formula(latex, math::render(expr, 19), Join::Block);
                let label = lang.tr("Copy LaTeX");
                container(column![
                    container(copy(label, source)).align_right(Fill),
                    container(value).center_x(Fill)
                ])
                .padding(12)
                .style(|_| panel(PANEL))
                .into()
            }
        };
        body = body.push(item);
    }
    body.into()
}

enum Kind {
    Plain(Arc<Rich>),
    Markdown(Vec<Block>),
}
pub(crate) struct ParsedMessage(Kind);
impl ParsedMessage {
    pub fn new(input: &str, user: bool) -> Self {
        Self(if user {
            Kind::Plain(Rich::plain(input))
        } else {
            Kind::Markdown(parse(input))
        })
    }
    pub fn view(&self, lang: UiLanguage) -> Ui<'static> {
        match &self.0 {
            Kind::Plain(content) => selectable(content, 15, Join::Block),
            Kind::Markdown(blocks) => render(lang, blocks),
        }
    }
}

#[derive(Default)]
pub(crate) struct LiveMessage(RefCell<Stream>);

#[derive(Default)]
struct Stream {
    stable: Vec<Block>,
    start: usize,
    seen: usize,
    deferred: Option<std::time::Instant>,
    active: Vec<Block>,
    #[cfg(test)]
    work: usize,
}
impl Stream {
    fn update(&mut self, source: &str) {
        if source.len() < self.seen {
            *self = Self::default();
        }
        if self.seen == source.len() {
            return;
        }
        let tail = &source[self.start..];
        let added = &source[self.seen..];
        let previous = self.seen - self.start;
        // Bound reparsing of one very long unbroken paragraph/fence by
        // geometric growth. The final commit always uses the complete source.
        if previous >= 4096 && added.len() < previous / 32 {
            // The idle redraw tick also flushes a short final delta during a pause.
            let since = self.deferred.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() < std::time::Duration::from_millis(160) {
                return;
            }
        }
        self.deferred = None;
        self.seen = source.len();
        #[cfg(test)]
        {
            self.work += tail.len();
        }
        // Only freeze top-level blocks. Blank lines inside a list, table,
        // code fence or display equation do not necessarily finish it.
        let mut boundary = 0;
        // Block offsets must refer to the original bytes. Converting inline
        // math delimiters shortens the text, so normalize only after splitting.
        if tail.contains('\n') {
            let mut depth = 0usize;
            for (event, range) in parser(tail).into_offset_iter() {
                if depth == 0 {
                    boundary = range.start;
                }
                match event {
                    Event::Start(_) => depth += 1,
                    Event::End(_) => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
        }
        if boundary > 0 {
            self.stable.extend(parse(&tail[..boundary]));
            self.start += boundary;
        }
        self.active = parse(&tail[boundary..]);
    }
}
impl LiveMessage {
    pub fn view(&self, lang: UiLanguage, source: &str) -> Ui<'static> {
        let mut stream = self.0.borrow_mut();
        stream.update(source);
        if stream.stable.is_empty() {
            return render(lang, &stream.active);
        }
        column![render(lang, &stream.stable), render(lang, &stream.active)]
            .spacing(9)
            .into()
    }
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
        let parts = |i: usize| match &rows[i].inline[0] {
            Inline::Text(t) => t.parts.as_slice(),
            _ => &[],
        };
        assert_eq!(rows[0].heading, Some(HeadingLevel::H1));
        assert_eq!(parts(0)[0].value, "Звіт 🌍");
        assert_eq!(parts(1)[0].font.weight, iced::font::Weight::Bold);
        assert!(parts(1)
            .iter()
            .any(|r| r.font.style == iced::font::Style::Italic));
        assert_eq!(parts(2)[0].font, Font::MONOSPACE);
        assert_eq!(rows[4].marker.as_deref(), Some("2."));
    }

    #[test]
    fn each_fence_preserves_its_own_code_including_unclosed_utf8_tail() {
        let blocks =
            parse("До\n\n~~~rust\n  let x = 1;\n~~~\n\nМіж\n\n```py\nprint('ї')\n# ще пишу 🌍");
        assert!(
            matches!(&blocks[..], [Block::Text(_),Block::Code{language:a,body:x,..},Block::Text(_),Block::Code{language:b,body:y,..}]
            if a=="rust" && &**x=="  let x = 1;\n" && b=="py" && &**y=="print('ї')\n# ще пишу 🌍")
        );
    }

    #[test]
    fn gfm_tables_tasks_quotes_links_and_nested_styles() -> AppResult<()> {
        let blocks=parse("| **А** | Б | В |\n| :--- | :---: | ---: |\n| x | `x` | ~~я~~ |\n\n> > - [x] так\n> >   - [ ] ні\n> >\n> > ~~~js\n> > foo()\n> > ~~~\n\n**bold *italics* ~~gone~~ `code`** [тест](https://example.org/a(b)?x=1&z=2) \\* \\_ \\\\");
        let [Block::Table(t), Block::Quote(outer), Block::Text(p)] = &blocks[..] else {
            return Err(AppError::Validation("missing GFM blocks".into()));
        };
        assert_eq!(
            t.alignment,
            [Alignment::Left, Alignment::Center, Alignment::Right]
        );
        assert_eq!(t.rows.len(), 2);
        assert!(matches!(&t.rows[1][1].inline[0],Inline::Text(r) if r.parts[0].inline_code));
        let [Block::Quote(inner)] = &outer[..] else {
            return Err(AppError::Validation("missing nested quote".into()));
        };
        assert!(
            matches!(&inner[..],[Block::Text(a),Block::Text(b),Block::Code{..}] if a.marker.as_deref()==Some("☑") && b.marker.as_deref()==Some("☐")&&b.depth==1)
        );
        let [Inline::Text(r)] = &p.inline[..] else {
            return Err(AppError::Validation("missing paragraph".into()));
        };
        assert!(r
            .parts
            .iter()
            .any(|p| p.strike && p.font.weight == iced::font::Weight::Bold));
        assert!(r
            .parts
            .iter()
            .any(|p| p.inline_code && p.font.weight == iced::font::Weight::Bold));
        assert!(r
            .parts
            .iter()
            .any(|p| p.font.style == iced::font::Style::Italic
                && p.font.weight == iced::font::Weight::Bold));
        let plain: String = r.parts.iter().map(|r| r.value.as_str()).collect();
        assert!(plain.ends_with("(https://example.org/a(b)?x=1&z=2) * _ \\"));
        Ok(())
    }
    #[test]
    fn long_fences_and_math() {
        let blocks =
            parse("````md\n```\n$x$\n```\n````\n\n\\[\\frac{a}{b}\\]\n\n\\(\\alpha\\) and $y$");
        assert!(
            matches!(&blocks[..],[Block::Code{body,..},Block::Math{source,..},Block::Text(p)] if &**body=="```\n$x$\n```\n" && &**source==r"\frac{a}{b}"&&p.inline.iter().filter(|v|matches!(v,Inline::Math(..))).count()==2)
        );
    }
    #[test]
    fn stream_reuses_finished_blocks_and_bounds_single_block_work() {
        let mut stream = Stream::default();
        let mut source = "~~~rust\nlet x = 1;\n~~~\n\nПочаток\n\n".to_owned();
        stream.update(&source);
        let first = match &stream.stable[0] {
            Block::Code { highlighted, .. } => Some(highlighted.clone()),
            _ => None,
        };
        for _ in 0..1000 {
            source.push_str("Наступне повідомлення 👩‍💻 \\(x^2\\).\n\n");
            stream.update(&source);
        }
        assert!(source.len() > 30_000 && stream.work < source.len() * 5);
        assert!(
            matches!(&stream.stable[0],Block::Code{highlighted,..} if first.as_ref().is_some_and(|r| Arc::ptr_eq(r,highlighted)))
        );
        let before = stream.work;
        stream.update(&source);
        assert_eq!(stream.work, before);
        let mut single = Stream::default();
        let text = "a".repeat(50000);
        for i in (1..=text.len()).step_by(50) {
            single.update(&text[..i]);
        }
        assert!(single.work < text.len() * 50);
        single.deferred = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1));
        single.update(&text);
        assert_eq!(single.seen, text.len());
    }
}
