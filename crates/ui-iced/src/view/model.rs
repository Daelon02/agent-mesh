//! The closed picker follows the selected name. The open list has its own
//! right-aligned layout so switching to a short name never clips longer options.
use super::*;
use iced::advanced::{
    layout, mouse, overlay, renderer, widget::Tree, Clipboard, Layout, Shell, Widget,
};
use iced::{Event, Length, Rectangle, Renderer, Vector};

const FONT_SIZE: f32 = 14.;
const PAD: f32 = 6.;
const PLACEHOLDER: &str = "Select model";
const HANDLE_SPACE: f32 = FONT_SIZE + 3. * PAD;

// The remaining header space can change before Windows resizes the window
// for the new DPI. Keep the status dot and tooltip when the caption won't fit.
pub(super) fn caption(label: String, split: bool, has_pin: bool) -> Ui<'static> {
    let text = container(text(label).size(12).color(MUTED)).padding(iced::Padding::ZERO.left(6));
    Element::new(Caption {
        content: text.into(),
        reserve: (if has_pin { 28. } else { 0. }) + if split { 60. } else { 0. },
        max_width: if split { 142. } else { 202. },
    })
}

struct Caption {
    content: Ui<'static>,
    reserve: f32,
    max_width: f32,
}

impl Widget<Msg, Theme, Renderer> for Caption {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        self.content.as_widget().tag()
    }
    fn state(&self) -> iced::advanced::widget::tree::State {
        self.content.as_widget().state()
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let natural = self
            .content
            .as_widget_mut()
            .layout(tree, renderer, &layout::Limits::NONE);
        let width = natural.size().width.min(self.max_width);
        if width + self.reserve > limits.max().width {
            layout::Node::new(Size::ZERO)
        } else {
            layout::Node::with_children(Size::new(width, natural.size().height), vec![natural])
        }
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
        if let Some(content) = layout.children().next() {
            self.content
                .as_widget()
                .draw(tree, renderer, theme, style, content, cursor, viewport);
        }
    }
}

pub(super) fn picker(
    lang: UiLanguage,
    id: ChatId,
    choices: Vec<Choice<Option<ModelId>>>,
    model: Option<&ModelId>,
) -> Ui<'static> {
    let current = choices
        .iter()
        .find(|choice| choice.0.as_ref() == model)
        .cloned();
    let label = current
        .as_ref()
        .map_or(lang.tr(PLACEHOLDER), |c| &c.1)
        .to_owned();
    let list = pick_list(choices, current, move |choice| Msg::SetModel(id, choice.0))
        .menu_style(super::menu_style)
        .placeholder(lang.tr(PLACEHOLDER))
        // Paint the measured, single-line label separately so long names cannot
        // wrap over the arrow or the composer in Split View.
        .style(|theme, status| iced::widget::pick_list::Style {
            text_color: Color::TRANSPARENT,
            placeholder_color: Color::TRANSPARENT,
            ..rail::chooser_style(theme, status)
        })
        .text_size(FONT_SIZE)
        .text_shaping(iced::widget::text::Shaping::Advanced)
        .padding([7., PAD]);
    Element::new(ModelPicker {
        label: text(label)
            .size(FONT_SIZE)
            .color(TEXT)
            .shaping(iced::widget::text::Shaping::Advanced)
            .wrapping(iced::widget::text::Wrapping::None)
            .into(),
        list: list.into(),
    })
}

struct ModelPicker {
    label: Ui<'static>,
    list: Ui<'static>,
}

impl Widget<Msg, Theme, Renderer> for ModelPicker {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.list), Tree::new(&self.label)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.list, &self.label]);
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }
    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let menu = self.list.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::NONE.max_width(480.),
        );
        let label = self.label.as_widget_mut().layout(
            &mut tree.children[1],
            renderer,
            &layout::Limits::NONE,
        );
        let size = menu.size();
        let width = (label.size().width.ceil() + HANDLE_SPACE).min(limits.max().width);
        let offset = Point::new(width - size.width, 0.);
        let label_top = (size.height - label.size().height) * 0.5;
        layout::Node::with_children(
            Size::new(width, size.height),
            vec![
                menu.move_to(offset),
                label.move_to(Point::new(PAD, label_top)),
            ],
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
        self.list.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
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
        self.list.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        let mut clip = layout.bounds();
        clip.width = (clip.width - HANDLE_SPACE + PAD).max(0.);
        if let (Some(label), Some(visible)) =
            (layout.children().nth(1), clip.intersection(viewport))
        {
            self.label.as_widget().draw(
                &tree.children[1],
                renderer,
                theme,
                style,
                label,
                cursor,
                &visible,
            );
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
        self.list.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Msg, Theme, Renderer>> {
        self.list.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next()?,
            renderer,
            viewport,
            translation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selected_label_sizes_the_control_but_not_the_menu() -> AppResult<()> {
        let renderer = Renderer::new(iced::Font::DEFAULT, 16.into());
        let id = ChatId(uuid::Uuid::from_u128(1));
        let names = [
            "GPT-5",
            "Orchestrator (Neon)",
            "An exceptionally long model name for a narrow pane",
        ];
        let widths = |selected: &str| -> AppResult<(f32, f32)> {
            let choices = names
                .iter()
                .map(|&name| Choice(Some(ModelId(name.into())), name.into()))
                .collect();
            let mut picker = picker(
                UiLanguage::English,
                id,
                choices,
                Some(&ModelId(selected.into())),
            );
            let mut tree = Tree::new(&picker);
            let node = picker.as_widget_mut().layout(
                &mut tree,
                &renderer,
                &layout::Limits::NONE.max_width(226.),
            );
            let bounds = node.bounds();
            let list = node
                .children()
                .first()
                .ok_or_else(|| AppError::NotFound("Model list".into()))?
                .bounds();
            assert!((list.x + list.width - bounds.width).abs() < 0.01);
            Ok((bounds.width, list.width))
        };
        let (short, menu) = widths(names[0])?;
        let (medium, same_menu) = widths(names[1])?;
        let (long, _) = widths(names[2])?;
        assert!(short < medium && medium < long);
        assert_eq!(long, 226.);
        assert_eq!(menu, same_menu);
        assert!(menu > long);
        Ok(())
    }
}
