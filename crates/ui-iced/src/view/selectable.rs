mod region;
use super::*;
use iced::advanced::{
    clipboard, layout, mouse, renderer,
    text::{self as shaping, Paragraph as _, Renderer as _},
    widget::{tree, Tree},
    Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::{
    keyboard::{
        self,
        key::{Code, Named, Physical},
    },
    Event, Length, Rectangle, Renderer,
};
pub(super) use region::feed;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Debug, Clone)]
pub(super) struct Run {
    pub value: String,
    pub font: Font,
    pub color: Option<Color>,
    pub strike: bool,
    pub inline_code: bool,
}

impl Run {
    pub fn plain(value: String) -> Self {
        Self {
            value,
            font: Font::DEFAULT,
            color: None,
            strike: false,
            inline_code: false,
        }
    }
}

#[derive(Debug)]
pub(super) struct Rich {
    pub parts: Vec<Run>,
    pub(super) plain: String,
    lines: Vec<usize>,
    stops: Vec<usize>,
    decorated: bool,
}

impl Rich {
    pub fn new(parts: Vec<Run>) -> Arc<Self> {
        let plain: String = parts.iter().map(|r| r.value.as_str()).collect();
        let lines = std::iter::once(0)
            .chain(plain.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let stops = plain
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([plain.len()])
            .collect();
        Arc::new(Self {
            decorated: parts.iter().any(|s| s.strike || s.inline_code),
            parts,
            plain,
            lines,
            stops,
        })
    }
    pub fn plain(s: &str) -> Arc<Self> {
        Self::new(vec![Run::plain(s.into())])
    }
    fn snap(&self, i: usize) -> usize {
        self.stops[self.stops.partition_point(|&p| p <= i).saturating_sub(1)]
    }
    fn word(&self, at: usize) -> Range<usize> {
        let at = self.snap(at.min(self.plain.len().saturating_sub(1)));
        self.plain
            .split_word_bound_indices()
            .find(|(i, w)| i + w.len() > at)
            .map_or(0..0, |(i, w)| self.snap(i)..self.snap(i + w.len()))
    }
    fn hit(&self, p: &Paragraph, point: Point) -> usize {
        // Iced's CharOffset is a UTF-8 byte index within the logical line,
        // not an offset into the complete paragraph.
        let Some(hit) = p.hit_test(point) else {
            return 0;
        };
        let line = p.buffer().hit(point.x, point.y).map_or(0, |c| c.line);
        self.snap(self.lines.get(line).copied().unwrap_or_default() + hit.cursor())
    }
}

type Paragraph = <Renderer as shaping::Renderer>::Paragraph;
#[derive(Default)]
struct State {
    paragraph: Paragraph,
    source: Option<Arc<Rich>>,
    width: f32,
    size: f32,
    selection: Option<Range<usize>>,
    bounds: Rectangle,
    join: Join,
    atomic: bool,
}

impl State {
    fn hit(&self, text: &Rich, point: Point, bounds: Rectangle) -> usize {
        if point.y < bounds.y {
            return 0;
        }
        if point.y >= bounds.y + bounds.height {
            return text.plain.len();
        }
        if self.atomic {
            return if point.x < bounds.center_x() {
                0
            } else {
                text.plain.len()
            };
        }
        text.hit(
            &self.paragraph,
            Point::new(point.x - bounds.x, point.y - bounds.y),
        )
    }
}

impl Rich {
    fn clicked(&self, at: usize, kind: mouse::click::Kind) -> Range<usize> {
        match kind {
            mouse::click::Kind::Single => at..at,
            mouse::click::Kind::Double => self.word(at),
            mouse::click::Kind::Triple => 0..self.plain.len(),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum Join {
    #[default]
    Block,
    Item(usize),
    Space,
    Line,
    Cell,
    Inline,
}
impl Join {
    fn append(self, out: &mut String, previous: Self) {
        match self {
            Self::Inline => {}
            Self::Space => out.push(' '),
            Self::Cell => out.push('\t'),
            Self::Line => out.push('\n'),
            Self::Item(depth) => {
                if matches!(previous, Self::Block) {
                    out.push('\n')
                }
                out.push('\n');
                for _ in 0..depth.min(8) {
                    out.push_str("  ")
                }
            }
            Self::Block => {
                if !out.ends_with('\n') {
                    out.push('\n')
                }
                if !out.ends_with("\n\n") {
                    out.push('\n')
                }
            }
        }
    }
}

pub(super) fn selectable(content: &Arc<Rich>, size: u16, join: Join) -> Ui<'static> {
    Element::new(SelectableRichText {
        content: Arc::clone(content),
        size: size.into(),
        join,
        formula: None,
    })
}

// Formulas act as indivisible objects when the range crosses them.
pub(super) fn formula(source: &Arc<Rich>, rendered: Ui<'static>, join: Join) -> Ui<'static> {
    Element::new(SelectableRichText {
        content: Arc::clone(source),
        size: 0.,
        join,
        formula: Some(rendered),
    })
}

struct SelectableRichText {
    content: Arc<Rich>,
    size: f32,
    join: Join,
    formula: Option<Ui<'static>>,
}

impl Widget<Msg, Theme, Renderer> for SelectableRichText {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }
    fn children(&self) -> Vec<Tree> {
        self.formula.iter().map(Tree::new).collect()
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(self.formula.as_slice());
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let changed = state
            .source
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &self.content));
        if changed {
            // A live reply can grow while the user is selecting its prefix.
            state.selection = state.selection.take().filter(|range| {
                state
                    .source
                    .as_ref()
                    .is_some_and(|old| self.content.plain.starts_with(&old.plain))
                    && self.content.snap(range.end) == range.end
            });
            state.source = Some(Arc::clone(&self.content));
        }
        if let Some(formula) = &mut self.formula {
            return formula
                .as_widget_mut()
                .layout(&mut tree.children[0], renderer, limits);
        }
        let width = limits.max().width;
        if changed || self.size != state.size {
            state.width = width;
            state.size = self.size;
            let spans: Vec<shaping::Span<'_, ()>> = self
                .content
                .parts
                .iter()
                .map(|run| {
                    let mut span = shaping::Span::new(run.value.as_str()).font(run.font);
                    span.color = run.color;
                    span
                })
                .collect();
            state.paragraph = Paragraph::with_spans(shaping::Text {
                content: &spans,
                bounds: Size::new(width, f32::INFINITY),
                size: self.size.into(),
                line_height: shaping::LineHeight::Relative(1.5),
                font: Font::DEFAULT,
                align_x: iced::alignment::Horizontal::Left.into(),
                align_y: iced::alignment::Vertical::Top,
                shaping: shaping::Shaping::Advanced,
                wrapping: shaping::Wrapping::WordOrGlyph,
            });
        } else if state.width != width {
            state.paragraph.resize(Size::new(width, f32::INFINITY));
            state.width = width;
        }
        layout::Node::new(limits.resolve(
            Length::Shrink,
            Length::Shrink,
            state.paragraph.min_bounds(),
        ))
    }
    fn mouse_interaction(
        &self,
        _: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) && cursor.is_over(*viewport) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        _: &Renderer,
        op: &mut dyn iced::advanced::widget::Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        state.bounds = layout.bounds();
        state.join = self.join;
        state.atomic = self.formula.is_some();
        op.custom(None, layout.bounds(), state);
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let state = tree.state.downcast_ref::<State>();
        let highlight = Color {
            a: 0.35,
            ..theme.palette().primary
        };
        if let Some(formula) = &self.formula {
            if state.selection.is_some() {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: clip,
                        ..Default::default()
                    },
                    highlight,
                );
            }
            formula.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                mouse::Cursor::Unavailable,
                viewport,
            );
            return;
        }
        let p = &state.paragraph;
        // Glyph coordinates include wrapping, RTL and font fallback. Walk
        // shaped clusters once instead of querying every span per glyph.
        if state.selection.is_some() || self.content.decorated {
            let mut rect = |area: Rectangle, color: Color| {
                if let Some(bounds) = area.intersection(&clip) {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds,
                            ..Default::default()
                        },
                        color,
                    );
                }
            };
            for line in p.buffer().layout_runs() {
                let y = bounds.y + line.line_top;
                if y + line.line_height <= clip.y || y >= clip.y + clip.height {
                    continue;
                }
                let start = self
                    .content
                    .lines
                    .get(line.line_i)
                    .copied()
                    .unwrap_or_default();
                // Tiny Skia computes damage per quad. Batch contiguous glyphs
                // in visual order, keeping selection above the other marks.
                let mut paint = |[code, strike, selected]: [bool; 3], area: Rectangle| {
                    if code {
                        rect(area, RAISED);
                    }
                    if strike {
                        rect(
                            Rectangle {
                                y: area.center_y(),
                                height: 1.3,
                                ..area
                            },
                            TEXT,
                        );
                    }
                    if selected {
                        rect(area, highlight);
                    }
                };
                const GLYPH_EPSILON: f32 = 0.01;
                let mut pending: Option<([bool; 3], Rectangle)> = None;
                for g in line.glyphs {
                    let area = Rectangle {
                        x: bounds.x + g.x,
                        y,
                        width: g.w,
                        height: line.line_height,
                    };
                    let run = self.content.parts.get(g.metadata);
                    let selected = state.selection.as_ref().is_some_and(|range| {
                        start + g.end > range.start && start + g.start < range.end
                    });
                    let marks = [
                        run.is_some_and(|r| r.inline_code),
                        run.is_some_and(|r| r.strike),
                        selected,
                    ];
                    if let Some((previous, span)) = pending.take() {
                        if previous == marks
                            && area.x <= span.x + span.width + GLYPH_EPSILON
                            && span.x <= area.x + area.width + GLYPH_EPSILON
                        {
                            pending = Some((marks, span.union(&area)));
                            continue;
                        }
                        paint(previous, span);
                    }
                    pending = (marks != [false; 3]).then_some((marks, area));
                }
                if let Some((marks, span)) = pending {
                    paint(marks, span);
                }
            }
        }
        renderer.fill_paragraph(p, bounds.position(), theme.palette().text, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::region::region;
    use super::*;
    use mouse::click::Kind;
    #[derive(Default)]
    struct Memory(String);
    impl Clipboard for Memory {
        fn read(&self, _: clipboard::Kind) -> Option<String> {
            None
        }
        fn write(&mut self, _: clipboard::Kind, s: String) {
            self.0 = s;
        }
    }
    #[test]
    fn physical_copy_from_second_line_and_escape() {
        use iced_runtime::UserInterface;
        let rich = Rich::plain("Перший рядок\nї👩‍💻e\u{301}");
        let mut renderer = Renderer::new(Font::DEFAULT, 16.into());
        let mut ui = UserInterface::build(
            region(
                ChatId(uuid::Uuid::nil()),
                selectable(&rich, 16, Join::Block),
            ),
            Size::new(420., 140.),
            Default::default(),
            &mut renderer,
        );
        let mut clip = Memory::default();
        let mut event = |ev, point, clip: &mut Memory| {
            let _ = ui.update(
                &[ev],
                mouse::Cursor::Available(point),
                &mut renderer,
                clip,
                &mut Vec::new(),
            );
        };
        let key = |key: keyboard::Key, code| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                repeat: false,
                modified_key: key.clone(),
                key,
                physical_key: Physical::Code(code),
                modifiers: keyboard::Modifiers::CTRL,
                location: keyboard::Location::Standard,
                text: None,
            })
        };
        let copy = key(keyboard::Key::Character("с".into()), Code::KeyC);
        let point = Point::new(1., 35.);
        event(
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            point,
            &mut clip,
        );
        let end = Point::new(240., 35.);
        event(
            Event::Mouse(mouse::Event::CursorMoved { position: end }),
            end,
            &mut clip,
        );
        event(
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            end,
            &mut clip,
        );
        event(copy.clone(), end, &mut clip);
        assert_eq!(clip.0, "ї👩‍💻e\u{301}");
        clip.0.clear();
        event(
            key(keyboard::Key::Named(Named::Escape), Code::Escape),
            end,
            &mut clip,
        );
        event(copy, end, &mut clip);
        assert!(clip.0.is_empty());
    }
    #[test]
    fn scroll_drag_in_split_view_copies_hidden_rows_once_and_clears_on_other_pane_click() {
        use iced_runtime::UserInterface;
        use mouse::{Button, Event as M, ScrollDelta};
        let rows: Vec<_> = (0..12).map(|i| format!("Рядок {i}")).collect();
        let sheet = iced::widget::column(
            rows.iter()
                .map(|line| selectable(&Rich::plain(line), 16, Join::Line)),
        );
        let left = region(
            ChatId(uuid::Uuid::nil()),
            scrollable(sheet).width(240).height(72),
        );
        let right = region(
            ChatId(uuid::Uuid::from_u128(2)),
            selectable(&Rich::plain("інший чат"), 16, Join::Block),
        );
        let mut renderer = Renderer::new(Font::DEFAULT, 16.into());
        let mut ui = UserInterface::build(
            row![left, right],
            Size::new(480., 80.),
            Default::default(),
            &mut renderer,
        );
        let mut clip = Memory::default();
        let start = Point::new(1., 10.);
        let end = Point::new(155., 60.);
        let copy = Event::Keyboard(keyboard::Event::KeyPressed {
            repeat: false,
            modified_key: keyboard::Key::Character("c".into()),
            key: keyboard::Key::Character("c".into()),
            physical_key: Physical::Code(Code::KeyC),
            modifiers: keyboard::Modifiers::CTRL,
            location: keyboard::Location::Standard,
            text: None,
        });
        for (point, event) in [
            (start, Event::Mouse(M::ButtonPressed(Button::Left))),
            (end, Event::Mouse(M::CursorMoved { position: end })),
            (
                end,
                Event::Mouse(M::WheelScrolled {
                    delta: ScrollDelta::Pixels { x: 0., y: -400. },
                }),
            ),
            (end, Event::Mouse(M::ButtonReleased(Button::Left))),
            (end, copy.clone()),
        ] {
            let _ = ui.update(
                &[event],
                mouse::Cursor::Available(point),
                &mut renderer,
                &mut clip,
                &mut Vec::new(),
            );
        }
        assert_eq!(clip.0, rows.join("\n"));
        clip.0.clear();
        let _ = ui.update(
            &[Event::Mouse(M::ButtonPressed(Button::Left)), copy],
            mouse::Cursor::Available(Point::new(245., 10.)),
            &mut renderer,
            &mut clip,
            &mut Vec::new(),
        );
        assert!(clip.0.is_empty());
    }
    #[test]
    fn stationary_drag_scrolls_both_ways_and_stops_scheduling_frames() -> AppResult<()> {
        use iced::window::{Event::RedrawRequested, RedrawRequest};
        use iced_runtime::{user_interface, UserInterface};
        use mouse::{Button, Event as M};
        let rows: Vec<_> = (0..12).map(|i| format!("Рядок {i}")).collect();
        let sheet = iced::widget::column(
            rows.iter()
                .map(|line| selectable(&Rich::plain(line), 16, Join::Line)),
        )
        .width(Fill);
        let mut renderer = Renderer::new(Font::DEFAULT, 16.into());
        // Three visible rows, initially at the bottom as in the real chat.
        let mut ui = UserInterface::build(
            feed(ChatId(uuid::Uuid::nil()), sheet),
            Size::new(240., 72.),
            Default::default(),
            &mut renderer,
        );
        let mut clip = Memory::default();
        let mut send = |event, point, clipboard: &mut Memory| {
            let (state, _) = ui.update(
                &[event],
                mouse::Cursor::Available(point),
                &mut renderer,
                clipboard,
                &mut Vec::new(),
            );
            match state {
                user_interface::State::Updated {
                    redraw_request: RedrawRequest::At(when),
                    ..
                } => Some(when),
                _ => None,
            }
        };
        let top = Point::new(1., 1.);
        let bottom = Point::new(155., 71.);
        let middle = Point::new(1., 36.);
        let press = Event::Mouse(M::ButtonPressed(Button::Left));
        let release = Event::Mouse(M::ButtonReleased(Button::Left));
        let moved = |position| Event::Mouse(M::CursorMoved { position });
        let copy = Event::Keyboard(keyboard::Event::KeyPressed {
            repeat: false,
            modified_key: keyboard::Key::Character("с".into()),
            key: keyboard::Key::Character("с".into()),
            physical_key: Physical::Code(Code::KeyC),
            modifiers: keyboard::Modifiers::CTRL,
            location: keyboard::Location::Standard,
            text: None,
        });

        for (from, to, expected) in [
            (Point::new(1., 60.), top, rows[..11].join("\n")),
            (top, bottom, rows.join("\n")),
        ] {
            send(press.clone(), from, &mut clip);
            let mut next = send(moved(to), to, &mut clip);
            let mut frames = 0;
            while let Some(when) = next {
                frames += 1;
                assert!(frames < 50, "redraw loop at scroll limit");
                next = send(Event::Window(RedrawRequested(when)), to, &mut clip);
            }
            assert!(frames > 1);
            send(release.clone(), to, &mut clip);
            send(copy.clone(), to, &mut clip);
            assert_eq!(clip.0, expected);
            clip.0.clear();
        }
        // A frame already queued when the drag stops must not restart scrolling.
        send(press, middle, &mut clip);
        let scheduled = send(moved(top), top, &mut clip)
            .ok_or_else(|| AppError::Validation("missing scroll frame".into()))?;
        send(moved(middle), middle, &mut clip);
        assert!(send(Event::Window(RedrawRequested(scheduled)), middle, &mut clip).is_none());
        let scheduled = send(moved(top), top, &mut clip)
            .ok_or_else(|| AppError::Validation("missing resumed scroll frame".into()))?;
        send(release, top, &mut clip);
        assert!(send(Event::Window(RedrawRequested(scheduled)), top, &mut clip).is_none());
        send(copy, top, &mut clip);
        assert_eq!(clip.0, rows[9]);
        Ok(())
    }

    #[test]
    fn clusters_and_reverse_drag() {
        let value = "ї е\u{301}👩‍💻 слово";
        let r = Rich::plain(value);

        let end = value.find(" слово").unwrap_or_default();
        let anchor = r.clicked(end, Kind::Single).start;
        assert_eq!(&r.plain[r.snap(5)..anchor], "е\u{301}👩‍💻");
        assert_eq!(r.snap(end - 1), "ї е\u{301}".len());
        assert_eq!(&r.plain[r.clicked(end + 2, Kind::Double)], "слово");
        assert_eq!(&r.plain[r.clicked(0, Kind::Triple)], value);
    }
}
