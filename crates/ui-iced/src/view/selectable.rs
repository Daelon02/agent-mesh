use super::*;
use iced::advanced::{
    clipboard, layout, mouse, renderer,
    text::{self as shaping, Paragraph as _, Renderer as _},
    widget::{tree, Tree},
    Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::{
    event,
    keyboard::{
        self,
        key::{Code, Named, Physical},
    },
    Event, Length, Rectangle, Renderer,
};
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
    plain: String,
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
    selection: Range<usize>,
    anchor: Option<usize>,
    click: Option<mouse::Click>,
}
impl State {
    fn select(&mut self, text: &Rich, at: usize, kind: mouse::click::Kind) {
        self.anchor = None;
        self.selection = match kind {
            mouse::click::Kind::Single => {
                self.anchor = Some(at);
                at..at
            }
            mouse::click::Kind::Double => text.word(at),
            mouse::click::Kind::Triple => 0..text.plain.len(),
        };
    }
    fn drag(&mut self, at: usize) {
        if let Some(start) = self.anchor {
            self.selection = start.min(at)..start.max(at);
        }
    }
    fn clear(&mut self) {
        self.selection = 0..0;
        self.anchor = None;
        self.click = None;
    }
}

pub(super) fn selectable(content: &Arc<Rich>, size: u16) -> Ui<'static> {
    Element::new(SelectableRichText {
        content: Arc::clone(content),
        size: size.into(),
    })
}
struct SelectableRichText {
    content: Arc<Rich>,
    size: f32,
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
    fn layout(&self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let width = limits.max().width;
        if state
            .source
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &self.content))
            || self.size != state.size
        {
            state.clear();
            state.source = Some(self.content.clone());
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
                horizontal_alignment: iced::alignment::Horizontal::Left,
                vertical_alignment: iced::alignment::Vertical::Top,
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
    fn on_event(
        &mut self,
        tree: &mut Tree,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        clipboard: &mut dyn Clipboard,
        _: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) -> event::Status {
        use mouse::{Button, Event as M};
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        match event {
            Event::Mouse(M::ButtonPressed(button)) => {
                let Some(pos) = cursor
                    .position_in(bounds)
                    .filter(|_| button == Button::Left && cursor.is_over(*viewport))
                else {
                    state.clear();
                    return event::Status::Ignored;
                };
                let click = mouse::Click::new(pos, button, state.click);
                state.click = Some(click);
                state.select(
                    &self.content,
                    self.content.hit(&state.paragraph, pos),
                    click.kind(),
                );
            }
            Event::Mouse(M::CursorMoved { .. }) if state.anchor.is_some() => {
                if let Some(p) = cursor.position_from(bounds.position()) {
                    let at = if p.y < 0. {
                        0
                    } else if p.y >= bounds.height {
                        self.content.plain.len()
                    } else {
                        self.content.hit(&state.paragraph, p)
                    };
                    state.drag(at);
                }
            }
            Event::Mouse(M::ButtonReleased(Button::Left)) if state.anchor.is_some() => {
                state.anchor = None
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                physical_key: Physical::Code(Code::KeyC),
                modifiers,
                ..
            }) if modifiers.control() && !state.selection.is_empty() => {
                clipboard.write(
                    clipboard::Kind::Standard,
                    self.content.plain[state.selection.clone()].to_owned(),
                );
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(Named::Escape),
                ..
            }) => {
                state.clear();
                return event::Status::Ignored;
            }
            Event::Window(iced::window::Event::Unfocused) => {
                state.anchor = None;
                return event::Status::Ignored;
            }
            _ => return event::Status::Ignored,
        }
        event::Status::Captured
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let state = tree.state.downcast_ref::<State>();
        let p = &state.paragraph;
        // Glyph coordinates include wrapping, RTL and font fallback. Walk
        // shaped clusters once instead of querying every span per glyph.
        if !state.selection.is_empty() || self.content.decorated {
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
                let start = self
                    .content
                    .lines
                    .get(line.line_i)
                    .copied()
                    .unwrap_or_default();
                for g in line.glyphs {
                    let area = Rectangle {
                        x: bounds.x + g.x,
                        y: bounds.y + line.line_top,
                        width: g.w,
                        height: line.line_height,
                    };
                    if let Some(run) = self.content.parts.get(g.metadata) {
                        if run.inline_code {
                            rect(area, RAISED);
                        }
                        if run.strike {
                            rect(
                                Rectangle {
                                    y: area.center_y(),
                                    height: 1.3,
                                    ..area
                                },
                                TEXT,
                            );
                        }
                    }
                    if !state.selection.is_empty()
                        && start + g.end > state.selection.start
                        && start + g.start < state.selection.end
                    {
                        rect(
                            area,
                            Color {
                                a: 0.35,
                                ..theme.palette().primary
                            },
                        );
                    }
                }
            }
        }
        renderer.fill_paragraph(p, bounds.position(), theme.palette().text, clip);
    }
}

#[cfg(test)]
mod tests {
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
        use iced_widget::runtime::UserInterface;
        let rich = Rich::plain("Перший рядок\nї👩‍💻e\u{301}");
        let mut renderer = Renderer::new(Font::DEFAULT, 16.into());
        let mut ui = UserInterface::build(
            selectable(&rich, 16),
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
    fn clusters_and_reverse_drag() {
        let value = "ї е\u{301}👩‍💻 слово";
        let r = Rich::plain(value);
        let mut s = State::default();
        let end = value.find(" слово").unwrap_or_default();
        s.select(&r, end, Kind::Single);
        s.drag(r.snap(5));
        assert_eq!(&r.plain[s.selection.clone()], "е\u{301}👩‍💻");
        assert_eq!(r.snap(end - 1), "ї е\u{301}".len());
        s.select(&r, end + 2, Kind::Double);
        assert_eq!(&r.plain[s.selection.clone()], "слово");
        s.select(&r, 0, Kind::Triple);
        assert_eq!(&r.plain[s.selection], value);
    }
}
