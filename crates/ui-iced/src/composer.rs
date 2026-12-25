use super::*;
use iced::{
    keyboard::{self, key::Named, Key},
    widget::text_editor::{Binding, Content, KeyPress, Status},
};

pub fn editor_id(id: ChatId) -> iced::widget::Id {
    iced::widget::Id::from(format!("editor-{id}"))
}

pub const SEARCH: &str = "directory-search";

// Normalize line endings to LF for stored drafts and outgoing messages.
pub fn prompt(content: &Content) -> String {
    let mut value = String::new();
    for (index, line) in content.lines().enumerate() {
        if index != 0 {
            value.push('\n');
        }
        value.push_str(&line.text);
    }
    value
}

#[derive(Clone)]
pub struct Transfer {
    pub agent: AgentId,
    pub chat: Option<ChatId>,
    pub instruction: String,
    pub approval: Option<(MessageId, EdgeId)>,
}

// Resolve whole names, including whitespace, before provider aliases. Do not
// send conversation context to an arbitrary account on an ambiguous match.
pub fn mention<'a>(
    d: &Data,
    source: AgentId,
    value: &'a str,
) -> AppResult<Option<(AgentId, &'a str)>> {
    let Some(rest) = value.trim_start().strip_prefix('@') else {
        return Ok(None);
    };
    let mut best = None;
    let mut rank = (0, false);
    let mut ambiguous = false;
    for node in &d.graph.nodes {
        let a = &node.agent;
        if a.id == source {
            continue;
        }
        let tagged = format!("{}#{}", a.name, a.id);
        for (alias, exact) in [
            (a.name.as_str(), true),
            (view::provider(a.provider_kind), false),
            (&tagged, true),
        ] {
            let Some(prefix) = rest.get(..alias.len()) else {
                continue;
            };
            let tail = &rest[prefix.len()..];
            if (!tail.is_empty() && !tail.starts_with(char::is_whitespace))
                || prefix.to_lowercase() != alias.to_lowercase()
            {
                continue;
            }
            let priority = (alias.len(), exact);
            if priority > rank {
                best = Some((a.id, tail.trim()));
                rank = priority;
                ambiguous = false;
            } else if priority == rank && best.is_some_and(|(id, _)| id != a.id) {
                ambiguous = true;
            }
        }
    }
    if ambiguous || best.is_none() {
        return Err(AppError::Validation(
            "Choose a unique destination from the @ list.".into(),
        ));
    }
    Ok(best)
}

pub fn destination(d: &Data, chat: ChatId, value: &str) -> AppResult<Option<Transfer>> {
    let source = d
        .chat(chat)
        .ok_or_else(|| AppError::NotFound("chat".into()))?
        .agent_id;
    let Some((agent, instruction)) = mention(d, source, value)? else {
        return Ok(None);
    };
    if instruction.is_empty() {
        return Err(AppError::Validation(
            "Add instructions after the agent name.".into(),
        ));
    }
    Ok(Some(Transfer {
        agent,
        chat: d.visible_target(agent),
        instruction: instruction.to_owned(),
        approval: None,
    }))
}

pub fn binding(id: ChatId, shortcut: SendShortcut, key: KeyPress) -> Option<Binding<Msg>> {
    if !matches!(key.status, Status::Focused { .. }) {
        return None;
    }
    match key.key.as_ref() {
        Key::Named(Named::Enter) => {
            let send = !key.modifiers.shift()
                && !key.modifiers.alt()
                && (shortcut == SendShortcut::Enter || key.modifiers.control());
            Some(if send {
                Binding::Custom(Msg::Send(id))
            } else {
                Binding::Enter
            })
        }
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
    if !palette_open
        && physical_key == Physical::Code(Code::Comma)
        && (modifiers.control() || modifiers.command())
        && !modifiers.alt()
        && !modifiers.shift()
    {
        return Some(Msg::Tab(Tab::Settings));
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
            Code::Digit5 => Msg::Tab(Tab::Plugins),
            Code::Digit6 => Msg::Tab(Tab::Knowledge),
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
        let key = |shortcut, status, modifiers| {
            binding(
                id,
                shortcut,
                KeyPress {
                    physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
                    modified_key: Key::Named(Named::Enter),
                    key: Key::Named(Named::Enter),
                    modifiers,
                    status,
                    text: None,
                },
            )
        };
        use keyboard::Modifiers;
        let enter = |status, mods| key(SendShortcut::Enter, status, mods);
        for mods in [
            Modifiers::empty(),
            Modifiers::SHIFT,
            Modifiers::CTRL | Modifiers::SHIFT,
        ] {
            assert!(matches!(
                key(
                    SendShortcut::CtrlEnter,
                    Status::Focused { is_hovered: false },
                    mods
                ),
                Some(Binding::Enter)
            ));
        }
        assert!(
            matches!(key(SendShortcut::CtrlEnter,Status::Focused { is_hovered: false },Modifiers::CTRL), Some(Binding::Custom(Msg::Send(chat))) if chat==id)
        );
        assert!(enter(Status::Active, Modifiers::empty()).is_none());
        assert!(
            matches!(enter(Status::Focused { is_hovered: false },Modifiers::empty()), Some(Binding::Custom(Msg::Send(chat))) if chat==id)
        );
        assert!(matches!(
            enter(Status::Focused { is_hovered: false }, Modifiers::SHIFT),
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
