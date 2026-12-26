//! Keep the scrolling transcript in one damage region on Tiny Skia.
use super::*;
use iced::advanced::{
    layout, mouse, overlay, renderer,
    widget::{Operation, Tree},
    Clipboard, Layout, Renderer as _, Shell, Widget,
};
use iced::{Event, Length, Rectangle, Renderer, Vector};

const GUTTER: f32 = 20.;

pub(super) fn transcript(messages: iced::widget::Column<'static, Msg>) -> Ui<'static> {
    let content = messages.width(Fill).padding([22., GUTTER]).max_width(820);
    Element::new(Transcript(container(content).center_x(Fill).into()))
}

struct Transcript(Ui<'static>);

impl Widget<Msg, Theme, Renderer> for Transcript {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.0));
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
        self.0
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        op: &mut dyn Operation,
    ) {
        self.0
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, op);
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
        self.0.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.0
            .as_widget()
            .mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Msg, Theme, Renderer>> {
        self.0.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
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
        let draw = |renderer: &mut Renderer| {
            self.0.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
        };
        let bounds = layout.bounds();
        let travel = bounds.height - viewport.height;
        if travel <= 0. || viewport.width <= GUTTER {
            return draw(renderer);
        }
        // Tiny Skia 0.14 diffs every glyph decoration and paragraph when
        // layer bounds are unchanged. A moving layer instead invalidates
        // its old and new bounds together. Vary only the clip in the empty
        // left padding, never the layout, translation or hit-test positions.
        let progress = ((viewport.y - bounds.y) / travel).clamp(0., 1.);
        let inset = GUTTER * 0.5 * progress;
        renderer.with_layer(
            Rectangle {
                x: viewport.x + inset,
                width: viewport.width - inset,
                ..*viewport
            },
            draw,
        );
    }
}
