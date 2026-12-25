//! Keep the chat's widget tree and scroll position, but suppress its input and
//! overlays. Iced's Stack otherwise draws hovered tooltips above every layer.
use super::*;
use iced::advanced::{
    layout, mouse, renderer,
    widget::{tree, Operation, Tree},
    Layout, Widget,
};
use iced::{Length, Rectangle, Renderer};

struct Backdrop<'a>(Ui<'a>);

pub(super) fn behind_menu<'a>(content: impl Into<Ui<'a>>) -> Ui<'a> {
    Element::new(Backdrop(content.into()))
}

impl Widget<Msg, Theme, Renderer> for Backdrop<'_> {
    fn tag(&self) -> tree::Tag {
        self.0.as_widget().tag()
    }
    fn state(&self) -> tree::State {
        self.0.as_widget().state()
    }
    fn children(&self) -> Vec<Tree> {
        self.0.as_widget().children()
    }
    fn diff(&self, tree: &mut Tree) {
        self.0.as_widget().diff(tree);
    }
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.0.as_widget_mut().layout(tree, renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        op: &mut dyn Operation,
    ) {
        self.0.as_widget_mut().operate(tree, layout, renderer, op);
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
        self.0.as_widget().draw(
            tree,
            renderer,
            theme,
            style,
            layout,
            mouse::Cursor::Unavailable,
            viewport,
        );
    }
}
