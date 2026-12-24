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

pub fn shortcut(event: iced::Event, palette_open: bool) -> Option<Msg> {
    use keyboard::key::{Code, Physical};
    use palette::{Command, Input};
    let iced::Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        physical_key,
        modifiers,
        ..
    }) = event
    else {
        return None;
    };
    if key == Key::Named(Named::Escape) {
        return Some(if palette_open {
            Msg::Palette(Input::Close)
        } else {
            Msg::SearchChats(None)
        });
    }
    if modifiers.command() && !modifiers.alt() && !modifiers.shift() {
        let Physical::Code(code) = physical_key else {
            return None;
        };
        return Some(match code {
            Code::KeyK => Msg::Palette(Input::Toggle),
            _ if palette_open => return None,
            Code::KeyN => Msg::Command(Command::NewChat),
            Code::KeyF => Msg::FindChats,
            Code::Backslash | Code::IntlBackslash => Msg::Command(Command::Split),
            Code::Digit1 => Msg::Tab(Tab::Chats),
            Code::Digit2 => Msg::Tab(Tab::Inbox),
            Code::Digit3 => Msg::Tab(Tab::Graph),
            Code::Digit4 => Msg::Tab(Tab::Logs),
            _ => return None,
        });
    }
    if !palette_open || !modifiers.is_empty() {
        return None;
    }
    Some(Msg::Palette(match key {
        Key::Named(Named::ArrowUp) => Input::Up,
        Key::Named(Named::ArrowDown) => Input::Down,
        Key::Named(Named::Enter) => Input::Enter,
        _ => return None,
    }))
}

pub fn shortcuts(palette_open: bool) -> Subscription<Msg> {
    if palette_open {
        iced::event::listen_with(|event, _, _| shortcut(event, true))
    } else {
        iced::event::listen_with(|event, _, _| shortcut(event, false))
    }
}

pub fn escape() -> Subscription<Msg> {
    iced::event::listen_with(|event, _, _| match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Escape),
            ..
        }) => Some(Msg::Close),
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
