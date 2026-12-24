use super::*;
use iced::{
    keyboard::{self, key::Named, Key},
    widget::text_editor::{Binding, Content, KeyPress, Status},
};

pub const SEARCH: &str = "directory-search";

// Content::text() appends a synthetic final newline. Keep only the user's edits.
pub fn prompt(content: &Content) -> String {
    let mut value = String::new();
    for (index, line) in content.lines().enumerate() {
        if index != 0 {
            value.push('\n');
        }
        value.push_str(&line);
    }
    value
}

pub fn binding(id: ChatId, key: KeyPress) -> Option<Binding<Msg>> {
    if key.status != Status::Focused {
        return None;
    }
    match key.key.as_ref() {
        Key::Named(Named::Enter) if !key.modifiers.shift() => Some(Binding::Custom(Msg::Send(id))),
        Key::Character("v") if key.modifiers.command() && !key.modifiers.alt() => {
            Some(Binding::Custom(Msg::ReadPaste(id)))
        }
        _ => Binding::from_key_press(key),
    }
}

pub fn shortcuts() -> Subscription<Msg> {
    iced::event::listen_with(|event, _, _| match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            ..
        }) if modifiers.command()
            && !modifiers.alt()
            && (key.as_ref() == Key::Character("k")
                || physical_key == keyboard::key::Physical::Code(keyboard::key::Code::KeyK)) =>
        {
            Some(Msg::FindChats)
        }
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            ..
        }) => Some(Msg::SearchChats(None)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enter_sends_only_from_focused_chat_and_shift_enter_inserts_a_line() {
        let id = ChatId(uuid::Uuid::from_u128(71));
        let enter = |status, modifiers| {
            binding(
                id,
                KeyPress {
                    key: Key::Named(Named::Enter),
                    modifiers,
                    status,
                    text: None,
                },
            )
        };
        use keyboard::Modifiers;
        assert!(enter(Status::Active, Modifiers::empty()).is_none());
        assert!(
            matches!(enter(Status::Focused,Modifiers::empty()), Some(Binding::Custom(Msg::Send(chat))) if chat==id)
        );
        assert!(matches!(
            enter(Status::Focused, Modifiers::SHIFT),
            Some(Binding::Enter)
        ));
        use iced::widget::text_editor::{Action, Edit};
        let mut editor = Content::new();
        for edit in [Edit::Insert('я'), Edit::Enter, Edit::Insert('🌍')] {
            editor.perform(Action::Edit(edit));
        }
        assert_eq!(prompt(&editor), "я\n🌍");
    }
}
