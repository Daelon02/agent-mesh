//! One selection per chat pane. Walk text leaves in widget order, including
//! offscreen leaves, so clipboard order never depends on pointer direction.
use super::*;
use iced::advanced::{
    overlay,
    widget::{operation::Scrollable, Id, Operation},
};
use iced::{
    time::{Duration, Instant},
    window, Vector,
};
use std::any::Any;

const EDGE: f32 = 52.;
const MAX_SPEED: f32 = 800.;
const FRAME: Duration = Duration::from_millis(16);
const MAX_STEP: Duration = Duration::from_millis(50);

// Use logical coordinates, including when the pointer is over the chat
// header or composer. Crossing horizontally into another pane pauses motion.
fn scroll_speed(bounds: Rectangle, point: Point) -> f32 {
    if point.x < bounds.x || point.x >= bounds.x + bounds.width || bounds.height <= 0. {
        return 0.;
    }
    let zone = EDGE.min(bounds.height / 4.);
    let top = (1. - (point.y - bounds.y) / zone).clamp(0., 1.);
    let bottom = (1. - (bounds.y + bounds.height - point.y) / zone).clamp(0., 1.);
    MAX_SPEED * (bottom - top)
}

// Only touch the outer, bottom-anchored feed. Never scroll a nested code
// card or table, even if it is directly under the pointer.
struct ScrollFeed {
    delta: f32,
    moved: bool,
    more: bool,
}

impl Operation for ScrollFeed {
    fn traverse(&mut self, _: &mut dyn FnMut(&mut dyn Operation)) {}

    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        let max = (content.height - bounds.height).max(0.);
        let target = (translation.y + self.delta).clamp(0., max);
        if target != translation.y {
            // Iced measures the offset from the bottom, translation from the top.
            state.scroll_to(scrollable::AbsoluteOffset {
                x: None,
                y: Some(max - target),
            });
            self.moved = true;
            self.more = target > 0. && target < max;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    block: usize,
    byte: usize,
}

struct Session {
    chat: ChatId,
    click: Option<mouse::Click>,
    anchor: Option<Anchor>,
}

struct Anchor {
    position: Position,
    source: Arc<Rich>,
    last_frame: Option<Instant>,
}

struct Region {
    chat: ChatId,
    child: Ui<'static>,
}

pub(crate) fn feed(chat: ChatId, content: impl Into<Ui<'static>>) -> Ui<'static> {
    region(
        chat,
        scrollable(content)
            .anchor_bottom()
            .height(Fill)
            .style(|theme, status| {
                let mut style = scrollable::default(theme, status);
                // A rounded track bleeds onto the header rule at fractional DPI
                // when the feed is repainted. Only the movable thumb needs ink.
                style.vertical_rail.background = None;
                style
            }),
    )
}

pub(super) fn region(chat: ChatId, child: impl Into<Ui<'static>>) -> Ui<'static> {
    Element::new(Region {
        chat,
        child: child.into(),
    })
}

// Scrollable reports its translation just before visiting its children.
// Restore the previous transform on return (tables/code scroll independently).
struct Visit<F> {
    visit: F,
    index: usize,
    offset: Vector,
    clip: Option<Rectangle>,
    pending: Option<(Vector, Rectangle)>,
}

impl<F: FnMut(usize, &mut State, Rectangle, Option<Rectangle>) + Send> Operation for Visit<F> {
    fn scrollable(
        &mut self,
        _: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.pending = Some((translation, bounds));
    }
    fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation)) {
        let Some((delta, bounds)) = self.pending.take() else {
            children(self);
            return;
        };
        let (offset, clip) = (self.offset, self.clip);
        self.clip = clip.and_then(|c| c.intersection(&(bounds - offset)));
        self.offset = offset + delta;
        children(self);
        self.offset = offset;
        self.clip = clip;
    }
    fn custom(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Any) {
        if let Some(state) = state.downcast_mut::<State>() {
            let bounds = state.bounds - self.offset;
            (self.visit)(self.index, state, bounds, self.clip);
            self.index += 1;
        }
    }
}

struct Page<'a, 'b> {
    child: &'a mut Ui<'static>,
    tree: &'a mut Tree,
    layout: Layout<'b>,
    renderer: &'a Renderer,
}

impl Page<'_, '_> {
    fn visit(&mut self, visit: impl FnMut(usize, &mut State, Rectangle, Option<Rectangle>) + Send) {
        self.child.as_widget_mut().operate(
            self.tree,
            self.layout,
            self.renderer,
            &mut Visit {
                visit,
                index: 0,
                offset: Vector::ZERO,
                clip: Some(self.layout.bounds()),
                pending: None,
            },
        );
    }

    fn press(
        &mut self,
        session: &mut Session,
        cursor: mouse::Cursor,
        button: mouse::Button,
    ) -> bool {
        let previous = session.click.take();
        session.anchor = None;
        self.visit(|block, state, bounds, clip| {
            state.selection = None;
            let Some(point) = cursor
                .position_over(bounds)
                .filter(|p| button == mouse::Button::Left && clip.is_some_and(|v| v.contains(*p)))
            else {
                return;
            };
            let Some(text) = &state.source else { return };
            let click = mouse::Click::new(point, button, previous);
            session.click = Some(click);
            let at = state.hit(text, point, bounds);
            if matches!(click.kind(), mouse::click::Kind::Single) {
                session.anchor = Some(Anchor {
                    position: Position { block, byte: at },
                    source: Arc::clone(text),
                    last_frame: None,
                });
            } else if state.atomic {
                state.selection = Some(0..text.plain.len());
            } else {
                state.selection = Some(text.clicked(at, click.kind()));
            }
        });
        session.click.is_some()
    }

    fn drag(&mut self, session: &mut Session, point: Point) {
        let Some(Anchor {
            position: anchor,
            source: original,
            ..
        }) = &session.anchor
        else {
            return;
        };
        let mut valid = false;
        let mut nearest = (f32::INFINITY, f32::INFINITY);
        let mut end = *anchor;
        self.visit(|block, state, bounds, clip| {
            let Some(text) = &state.source else { return };
            if block == anchor.block {
                valid = Arc::ptr_eq(original, text) || text.plain.starts_with(&original.plain);
            }
            let Some(visible) = clip.and_then(|c| c.intersection(&bounds)) else {
                return;
            };
            // Prefer the row under the pointer, then the closest cell on it.
            let distance = (
                (visible.y - point.y)
                    .max(point.y - visible.y - visible.height)
                    .max(0.),
                (visible.x - point.x)
                    .max(point.x - visible.x - visible.width)
                    .max(0.),
            );
            if distance < nearest {
                nearest = distance;
                end = Position {
                    block,
                    byte: state.hit(text, point, bounds),
                };
            }
        });
        if !valid {
            session.anchor = None;
            self.clear();
            return;
        }
        let (first, last) = ((*anchor).min(end), (*anchor).max(end));
        self.visit(|block, state, _, _| {
            state.selection = state.source.as_ref().and_then(|text| {
                if !(first.block..=last.block).contains(&block) {
                    return None;
                }
                let start = if block == first.block {
                    text.snap(first.byte)
                } else {
                    0
                };
                let stop = if block == last.block {
                    last.byte
                } else {
                    text.plain.len()
                };
                // Empty intermediate cells still occupy a column in TSV.
                (start < stop || (block > first.block && block < last.block)).then_some(start..stop)
            });
        });
    }

    fn advance(
        &mut self,
        session: &mut Session,
        cursor: mouse::Cursor,
        now: Instant,
        shell: &mut Shell<'_, Msg>,
    ) {
        let Some(anchor) = session.anchor.as_mut() else {
            return;
        };
        let Some(previous) = anchor.last_frame.take() else {
            return;
        };
        let Some(point) = cursor.position() else {
            return;
        };
        let speed = scroll_speed(self.layout.bounds(), point);
        if speed == 0. {
            return;
        }
        let elapsed = now.saturating_duration_since(previous).min(MAX_STEP);
        if elapsed < FRAME {
            anchor.last_frame = Some(previous);
            shell.request_redraw_at(previous + FRAME);
            return;
        }
        let mut step = ScrollFeed {
            delta: speed * elapsed.as_secs_f32(),
            moved: false,
            more: false,
        };
        self.child
            .as_widget_mut()
            .operate(self.tree, self.layout, self.renderer, &mut step);
        if step.moved {
            self.drag(session, point);
        }
        if let Some(anchor) = session.anchor.as_mut().filter(|_| step.more) {
            anchor.last_frame = Some(now);
            shell.request_redraw_at(now + FRAME);
        }
    }

    fn clear(&mut self) {
        self.visit(|_, state, _, _| state.selection = None);
    }

    fn copy(&mut self) -> String {
        let mut output = String::new();
        let mut previous = None;
        self.visit(|_, state, _, _| {
            let (Some(text), Some(range)) = (&state.source, &state.selection) else {
                return;
            };
            if let Some(prev) = previous {
                state.join.append(&mut output, prev);
            }
            output.push_str(&text.plain[range.clone()]);
            previous = Some(state.join);
        });
        output
    }
}

impl Widget<Msg, Theme, Renderer> for Region {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Session>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Session {
            chat: self.chat,
            click: None,
            anchor: None,
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.child)]
    }
    fn diff(&self, tree: &mut Tree) {
        if tree.state.downcast_ref::<Session>().chat != self.chat {
            tree.state = self.state();
            tree.children = self.children();
        } else {
            tree.children[0].diff(&self.child);
        }
    }
    fn size(&self) -> Size<Length> {
        self.child.as_widget().size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.child
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.child
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if tree.state.downcast_ref::<Session>().anchor.is_some() {
            return mouse::Interaction::Text;
        }
        self.child.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.child.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }
    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Msg, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        use mouse::{Button, Event as M};
        let session = tree.state.downcast_mut::<Session>();
        let mut page = Page {
            child: &mut self.child,
            tree: &mut tree.children[0],
            layout,
            renderer,
        };
        match event {
            Event::Mouse(M::ButtonPressed(button)) => {
                shell.request_redraw();
                if page.press(session, cursor, *button) {
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(M::CursorMoved { .. }) if session.anchor.is_some() => {
                if let Some(point) = cursor.position() {
                    page.drag(session, point);
                    if let Some(anchor) = &mut session.anchor {
                        if scroll_speed(layout.bounds(), point) == 0. {
                            anchor.last_frame = None;
                            shell.request_redraw();
                        } else {
                            let last = anchor.last_frame.get_or_insert_with(Instant::now);
                            shell.request_redraw_at(*last + FRAME);
                        }
                    }
                }
                shell.capture_event();
                return;
            }
            Event::Window(window::Event::RedrawRequested(now)) if session.anchor.is_some() => {
                page.advance(session, cursor, *now, shell);
            }
            Event::Mouse(M::ButtonReleased(Button::Left)) if session.anchor.is_some() => {
                session.anchor = None;
                shell.capture_event();
                return;
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                physical_key: Physical::Code(Code::KeyC),
                modifiers,
                ..
            }) if modifiers.control() => {
                let value = page.copy();
                if !value.is_empty() {
                    clipboard.write(clipboard::Kind::Standard, value);
                    shell.capture_event();
                    return;
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(Named::Escape),
                ..
            }) => {
                page.clear();
                shell.request_redraw();
                session.anchor = None;
                session.click = None;
            }
            Event::Mouse(M::CursorLeft) | Event::Window(window::Event::Unfocused) => {
                session.anchor = None
            }
            _ => {}
        }
        let wheel = matches!(event, Event::Mouse(M::WheelScrolled { .. }));
        self.child.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if wheel && session.anchor.is_some() {
            shell.request_redraw();
            if let Some(point) = cursor.position() {
                Page {
                    child: &mut self.child,
                    tree: &mut tree.children[0],
                    layout,
                    renderer,
                }
                .drag(session, point);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_tracks_edge_proximity_and_stays_inside_the_active_pane() {
        let area = Rectangle {
            x: 300.,
            y: 44.,
            width: 450.,
            height: 600.,
        };
        let speed = |y| scroll_speed(area, Point::new(350., y));
        assert_eq!(speed(44.), -MAX_SPEED);
        assert!(speed(44.) < speed(70.) && speed(70.) < 0.);
        assert_eq!(speed(300.), 0.);
        assert!(speed(620.) > 0. && speed(620.) < speed(644.));
        assert_eq!(speed(700.), MAX_SPEED);
        assert_eq!(scroll_speed(area, Point::new(751., 644.)), 0.);
    }
}
