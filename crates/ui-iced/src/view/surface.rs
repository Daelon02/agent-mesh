//! Tiny Skia 0.13 applies the canvas translation *after* the DPI scale.
//! Draw in window coordinates instead so paths, text and controls agree
//! at fractional DPI, including inside a translated scrollable.
use super::*;
use iced::advanced::{
    graphics::geometry::Renderer as _, layout, mouse, renderer, widget::tree, Clipboard, Layout,
    Renderer as _, Shell, Widget,
};
use iced::{event, Length, Rectangle, Renderer, Vector};

struct Surface<P> {
    program: P,
    side: Length,
}

pub(super) fn surface_canvas<'a>(
    program: impl canvas::Program<Msg> + 'a,
    side: impl Into<Length>,
) -> Ui<'a> {
    Element::new(Surface {
        program,
        side: side.into(),
    })
}

impl<P: canvas::Program<Msg>> Widget<Msg, Theme, Renderer> for Surface<P> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Surface<P::State>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(P::State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.side, self.side)
    }

    fn layout(&self, _: &mut tree::Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, self.side, self.side)
    }

    fn on_event(
        &mut self,
        tree: &mut tree::Tree,
        event: iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _: &Rectangle,
    ) -> event::Status {
        let input = match event {
            iced::Event::Mouse(e) => canvas::Event::Mouse(e),
            iced::Event::Keyboard(e) => canvas::Event::Keyboard(e),
            iced::Event::Touch(e) => canvas::Event::Touch(e),
            iced::Event::Window(_) => return event::Status::Ignored,
        };
        let (status, message) = self.program.update(
            tree.state.downcast_mut::<P::State>(),
            input,
            layout.bounds(),
            cursor,
        );
        if let Some(message) = message {
            shell.publish(message);
        }
        status
    }

    fn mouse_interaction(
        &self,
        tree: &tree::Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &Renderer,
    ) -> mouse::Interaction {
        self.program.mouse_interaction(
            tree.state.downcast_ref::<P::State>(),
            layout.bounds(),
            cursor,
        )
    }

    fn draw(
        &self,
        tree: &tree::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else {
            return;
        };
        renderer.with_layer(visible, |renderer| {
            // The clip is already in window coordinates. Undo the parent
            // scroll translation once, without moving the hit-test bounds.
            let Some(layer) = renderer.layers().last() else {
                return;
            };
            let offset = layer.bounds.position() - visible.position();
            let absolute = bounds + offset;
            let state = tree.state.downcast_ref::<P::State>();
            renderer.with_translation(Vector::new(-offset.x, -offset.y), |renderer| {
                for geometry in self.program.draw(state, renderer, theme, absolute, cursor) {
                    renderer.draw_geometry(geometry);
                }
            });
        });
    }
}
