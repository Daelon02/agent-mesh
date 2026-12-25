use super::*;
use iced::widget::{column, mouse_area, Space};
use palette::{Command, Input, Palette, WINDOW};

fn symbol(command: Command) -> Icon {
    match command {
        Command::NewChat | Command::NewAgent | Command::NewProject => Icon::Plus,
        Command::Chat(_) | Command::Open(Tab::Chats) => Icon::Chat,
        Command::Open(Tab::Inbox) => Icon::Inbox,
        Command::Open(Tab::Graph) => Icon::Graph,
        Command::Open(Tab::Plugins) => Icon::Plugins,
        Command::Open(Tab::Knowledge) => Icon::Knowledge,
        Command::Open(Tab::Logs) => Icon::Logs,
        Command::Open(Tab::Settings) => Icon::Settings,
        Command::Agent(_) => Icon::Account,
        Command::Refresh => Icon::Refresh,
        Command::Project(_) => Icon::Folder,
        Command::Split => Icon::Split,
    }
}

pub(super) fn overlay<'a>(lang: UiLanguage, menu: &'a Palette, base: impl Into<Ui<'a>>) -> Ui<'a> {
    let search = row![
        icon(Icon::Search, MUTED),
        text_input(
            lang.tr("Search commands, chats, agents and projects"),
            &menu.query
        )
        .id(iced::widget::Id::new(palette::FIELD))
        .on_input(|q| Msg::Palette(Input::Search(q)))
        .padding(8)
        .size(16)
        .style(|_, _| text_input::Style {
            background: PANEL.into(),
            border: Border::default(),
            icon: MUTED,
            placeholder: MUTED,
            value: TEXT,
            selection: LINE,
        }),
        button(text("Esc").size(12))
            .on_press(Msg::Palette(Input::Close))
            .padding([4, 8])
            .style(|_, s| btn(LINE, MUTED, s))
    ]
    .align_y(Center)
    .spacing(4);
    let mut results = column![].spacing(2);
    let mut category = "";
    for (index, item) in menu
        .items
        .iter()
        .enumerate()
        .skip(menu.start())
        .take(WINDOW)
    {
        if category != lang.tr(item.category()) {
            category = lang.tr(item.category());
            results = results.push(container(section(category)).padding([6, 10]));
        }
        let selected = index == menu.selected;
        let fg = if selected { ACCENT } else { MUTED };
        let bg = if selected { LINE } else { PANEL };
        let line = row![
            icon(symbol(item.command), fg),
            text(short(&item.title, 36))
                .size(14)
                .width(Fill)
                .wrapping(text::Wrapping::None),
            text(short(&item.detail, 34))
                .size(12)
                .color(fg)
                .wrapping(text::Wrapping::None)
        ]
        .align_y(Center)
        .spacing(10);
        results = results.push(
            button(line)
                .padding([8, 10])
                .width(Fill)
                .clip(true)
                .style(move |_, s| btn(bg, TEXT, s))
                .on_press(Msg::Palette(Input::Pick(index))),
        );
    }
    if menu.items.is_empty() {
        results = results.push(
            container(note(lang.tr("No results found")))
                .center_x(Fill)
                .padding(30),
        );
    }
    let count = menu.items.len();
    let footer = row![
        text(lang.tr("↑ ↓   Navigate       Enter   Select"))
            .size(12)
            .color(MUTED),
        horizontal_space(),
        text(format!("{} / {count}", (menu.selected + 1).min(count)))
            .size(12)
            .color(MUTED)
    ];
    let list = mouse_area(results).on_scroll(|delta| {
        let y = match delta {
            iced::mouse::ScrollDelta::Lines { y, .. }
            | iced::mouse::ScrollDelta::Pixels { y, .. } => y,
        };
        Msg::Palette(if y > 0. { Input::Up } else { Input::Down })
    });
    let popup = container(
        column![
            search,
            iced::widget::rule::horizontal(8),
            list,
            iced::widget::rule::horizontal(10),
            container(footer).padding([4, 10])
        ]
        .spacing(4),
    )
    .width(560)
    .padding(12)
    .style(|_| panel(PANEL));
    let close = mouse_area(
        container(Space::new().width(Fill).height(Fill))
            .style(|_| surface(Color { a: 0.68, ..BG }, 0.)),
    )
    .on_press(Msg::Palette(Input::Close))
    .on_right_press(Msg::Palette(Input::Close));
    // Keep the search field stationary as the result list shrinks.
    let anchored = container(opaque(popup)).height(570);
    stack![
        backdrop::behind_menu(base),
        close,
        container(anchored).center(Fill)
    ]
    .into()
}
