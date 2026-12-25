//! The scrollable already translates pointer coordinates into content space.
//! Hit-test the same layouts we draw, including after scrolling or a directory refresh.
use super::*;
use iced::advanced::{
    layout, mouse, overlay, renderer,
    widget::{tree, Operation, Tree},
    Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::widget::{scrollable, Column};
use iced::{keyboard, window, Event, Length, Rectangle, Renderer, Vector};

const THRESHOLD: f32 = 5.;
const EDGE: f32 = 26.;
const STEP: f32 = 9.;
const LIST: &str = "chat-directory";
pub(super) const OPTIONS_WIDTH: f32 = 30.;

pub(crate) fn scroll_to_top() -> Task<Msg> {
    iced::widget::operation::snap_to(
        iced::widget::Id::new(LIST),
        scrollable::RelativeOffset::START,
    )
}

pub(crate) fn scroll(delta: f32) -> Task<Msg> {
    iced::widget::operation::scroll_by(
        iced::widget::Id::new(LIST),
        scrollable::AbsoluteOffset { x: 0., y: delta },
    )
}

pub(super) enum Row {
    Plain,
    Pinned,
    Projects,
    Pin(ChatId),
    Group(ChatGroup, bool),
    Chat(ChatId, ChatGroup),
}

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Chat(ChatId),
    Project(ChatGroup),
}

impl Row {
    fn source(&self) -> Option<Source> {
        match self {
            Row::Pin(id) | Row::Chat(id, _) => Some(Source::Chat(*id)),
            Row::Group(ChatGroup::Ungrouped, _) => None,
            Row::Group(key, _) => Some(Source::Project(key.clone())),
            _ => None,
        }
    }
    fn click(&self, source: &Source) -> Option<Msg> {
        if self.source().as_ref() != Some(source) {
            return None;
        }
        match self {
            Row::Pin(id) | Row::Chat(id, _) => Some(Msg::ChooseChat(*id)),
            Row::Group(key, open) => Some(Msg::Expand(key.clone(), !*open)),
            _ => None,
        }
    }
    fn change(&self, source: &Source, after: bool) -> Option<Msg> {
        if self.source().as_ref() == Some(source) {
            return None;
        }
        match source {
            Source::Chat(id) => {
                let change = match self {
                    Row::Pin(anchor) if after => ChatChange::PinAfter(*anchor),
                    Row::Pin(anchor) => ChatChange::PinBefore(*anchor),
                    Row::Chat(_, group) | Row::Group(group, _) => ChatChange::Group(group.clone()),
                    _ => return None,
                };
                Some(Msg::DropChat(*id, change))
            }
            Source::Project(key) => {
                let target = match self {
                    Row::Pinned | Row::Pin(_) => Placement::Pinned,
                    Row::Projects => Placement::Projects,
                    Row::Group(other, _) | Row::Chat(_, other)
                        if other == key || *other == ChatGroup::Ungrouped =>
                    {
                        return None
                    }
                    Row::Group(other, _) if !after => Placement::Before(other.clone()),
                    Row::Group(other, _) | Row::Chat(_, other) => Placement::After(other.clone()),
                    Row::Plain => return None,
                };
                Some(Msg::MoveGroup(key.clone(), target))
            }
        }
    }
}

#[derive(Default)]
enum Gesture {
    #[default]
    Idle,
    Pressed(Source, Point),
    Moving(Source),
}

pub(super) struct Directory {
    content: Column<'static, Msg>,
    rows: Vec<Row>,
}

impl Directory {
    pub fn new() -> Self {
        Self {
            content: Column::new().spacing(2).padding([0, 3]).width(Fill),
            rows: Vec::new(),
        }
    }
    pub fn push(mut self, row: Row, item: impl Into<Ui<'static>>) -> Self {
        self.rows.push(row);
        self.content = self.content.push(item);
        self
    }
    pub fn view(self) -> Ui<'static> {
        scrollable(Element::new(self))
            .id(iced::widget::Id::new(LIST))
            .width(Fill)
            .height(Fill)
            .into()
    }
    fn hit(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> Option<(&Row, Rectangle, Point)> {
        let p = cursor.position()?;
        self.rows
            .iter()
            .zip(layout.children())
            .find_map(|(row, child)| {
                let bounds = child.bounds();
                // Allow a drop in the small gap between consecutive rows.
                let area = Rectangle {
                    y: bounds.y - 1.,
                    height: bounds.height + 2.,
                    ..bounds
                };
                area.contains(p).then_some((row, bounds, p))
            })
    }
}
impl Widget<Msg, Theme, Renderer> for Directory {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Gesture>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Gesture::Idle)
    }
    fn children(&self) -> Vec<Tree> {
        self.content.children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.content.diff(tree)
    }
    fn size(&self) -> Size<Length> {
        self.content.size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.layout(tree, renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        op: &mut dyn Operation,
    ) {
        self.content.operate(tree, layout, renderer, op);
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
        let gesture = tree.state.downcast_mut::<Gesture>();
        match (event, &*gesture) {
            (Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), _) => {
                *gesture = Gesture::Idle;
                if let Some((row, b, p)) = self.hit(layout, cursor) {
                    if let Some(id) = row.source().filter(|_| p.x < b.x + b.width - OPTIONS_WIDTH) {
                        *gesture = Gesture::Pressed(id, p);
                        shell.capture_event();
                        return;
                    }
                }
            }
            (Event::Mouse(mouse::Event::CursorMoved { .. }), Gesture::Pressed(id, origin)) => {
                if cursor
                    .position()
                    .is_none_or(|p| p.distance(*origin) >= THRESHOLD)
                {
                    *gesture = Gesture::Moving(id.clone());
                    shell.request_redraw();
                }
                shell.capture_event();
                return;
            }
            (Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)), state)
                if !matches!(state, Gesture::Idle) =>
            {
                if let Some((row, b, p)) = self.hit(layout, cursor) {
                    let message = match state {
                        Gesture::Pressed(source, _) => row.click(source),
                        Gesture::Moving(source) => row.change(source, p.y >= b.center_y()),
                        Gesture::Idle => None,
                    };
                    if let Some(msg) = message {
                        shell.publish(msg);
                    }
                }
                *gesture = Gesture::Idle;
                shell.request_redraw();
                shell.capture_event();
                return;
            }
            (
                Event::Mouse(mouse::Event::CursorLeft)
                | Event::Window(window::Event::Unfocused)
                | Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }),
                Gesture::Moving(_) | Gesture::Pressed(..),
            ) => {
                shell.request_redraw();
                *gesture = Gesture::Idle;
            }
            (Event::Window(window::Event::RedrawRequested(_)), Gesture::Moving(_)) => {
                if let Some(p) = cursor.position_over(*viewport) {
                    let b = layout.bounds();
                    let step = if p.y < viewport.y + EDGE && viewport.y > b.y {
                        -STEP
                    } else if p.y > viewport.y + viewport.height - EDGE
                        && viewport.y + viewport.height < b.y + b.height
                    {
                        STEP
                    } else {
                        0.
                    };
                    if step != 0. {
                        shell.publish(Msg::ScrollChats(step));
                        shell.request_redraw();
                    }
                }
            }
            _ => {}
        }
        self.content.update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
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
        let gesture = tree.state.downcast_ref::<Gesture>();
        let Gesture::Moving(id) = gesture else {
            return self
                .content
                .draw(tree, renderer, theme, style, layout, cursor, viewport);
        };
        self.content.draw(
            tree,
            renderer,
            theme,
            style,
            layout,
            mouse::Cursor::Unavailable,
            viewport,
        );
        if let Some((row, b, p)) = self.hit(layout, cursor) {
            let after = p.y >= b.center_y();
            if let Some(change) = row.change(id, after) {
                let (bounds, color) = match change {
                    Msg::MoveGroup(_, Placement::After(ref group)) => {
                        let bottom = self
                            .rows
                            .iter()
                            .rev()
                            .zip(layout.children().rev())
                            .find_map(|(r, node)| match r {
                                Row::Chat(_, g) | Row::Group(g, _) if g == group => {
                                    Some(node.bounds().y + node.bounds().height)
                                }
                                _ => None,
                            })
                            .unwrap_or(b.y + b.height);
                        (
                            Rectangle {
                                y: bottom - 1.,
                                height: 2.,
                                ..b
                            },
                            ACCENT,
                        )
                    }
                    Msg::MoveGroup(_, Placement::Pinned | Placement::Projects)
                    | Msg::DropChat(_, ChatChange::Group(_)) => (b, Color { a: 0.22, ..ACCENT }),
                    _ => (
                        Rectangle {
                            y: if after { b.y + b.height - 1. } else { b.y - 1. },
                            height: 2.,
                            ..b
                        },
                        ACCENT,
                    ),
                };
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        border: Border {
                            radius: 7.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                    color,
                );
            }
        }
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        if matches!(tree.state.downcast_ref::<Gesture>(), Gesture::Moving(_)) {
            return mouse::Interaction::Grabbing;
        }
        self.content
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }
    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Msg, Theme, Renderer>> {
        if matches!(tree.state.downcast_ref::<Gesture>(), Gesture::Moving(_)) {
            return None;
        }
        self.content
            .overlay(tree, layout, renderer, viewport, translation)
    }
}
