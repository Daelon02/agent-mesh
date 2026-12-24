use super::*;
mod backdrop;
pub(crate) mod drag;
pub(crate) mod limits;
mod model;
mod rail;
use iced::{
    color,
    widget::{
        button, canvas, column, container, horizontal_space, opaque, pick_list, row, scrollable,
        stack, text, text_editor, text_input,
    },
    Alignment::Center,
    Border, Color, Element, Fill, Font, Theme,
};
use rail::{icon, icon_button, Icon};
use std::fmt::Display;
type Ui<'a> = Element<'a, Msg>;
pub const ACCENT: Color = color!(0x61e2c1);
pub const MUTED: Color = color!(0xa5a9b2);
pub const TEXT: Color = color!(0xeff0f3);
pub const PANEL: Color = color!(0x212225);
pub const LINE: Color = color!(0x36383d);
pub const AMBER: Color = color!(0xf6bb68);
const RED: Color = color!(0xff8992);
const BG: Color = color!(0x151619);
const RAISED: Color = color!(0x2d2f34);
const SELECTED: Color = color!(0x193739);
pub fn theme() -> Theme {
    Theme::custom(
        "Mesh".into(),
        iced::theme::Palette {
            background: BG,
            text: TEXT,
            primary: ACCENT,
            success: ACCENT,
            danger: RED,
        },
    )
}
pub fn short(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s.into()
    }
}
pub fn provider(p: ProviderKind) -> &'static str {
    match p {
        ProviderKind::ChatGpt => "ChatGPT",
        ProviderKind::Antigravity => "Antigravity",
        ProviderKind::ClaudeDesktop => "Claude",
        ProviderKind::Gemini => "Gemini",
    }
}
fn login_status(stage: LoginStage, kind: ProviderKind) -> String {
    let cli = if kind == ProviderKind::Gemini {
        "Antigravity CLI"
    } else {
        "Claude Code"
    };
    match stage {
        LoginStage::CheckingClient => format!("Checking {cli}…"),
        LoginStage::DownloadPercent(n) => format!("Downloading {cli} · {n}%"),
        LoginStage::Downloading => format!("Downloading {cli}…"),
        LoginStage::Verifying => format!("Verifying and installing {cli}…"),
        LoginStage::Browser if kind == ProviderKind::ClaudeDesktop => {
            "Claude Code · Pro, Max or Ultra required".into()
        }
        LoginStage::Browser => "Waiting for browser sign-in…".into(),
        LoginStage::CheckingAccount => "Checking subscription…".into(),
        LoginStage::LoadingModels => "Loading models…".into(),
    }
}
fn file_card(card: &attachments::Card, target: viewer::Target) -> Ui<'static> {
    let remove = match target {
        viewer::Target::Draft(id, index) => {
            Some(Msg::Attach(attachments::Input::Remove(id, index)))
        }
        viewer::Target::Sent(..) => None,
    };
    let size = if card.size >= 1024 * 1024 {
        format!("{:.1} MB", card.size as f32 / 1_048_576.)
    } else {
        format!("{} KB", card.size.div_ceil(1024))
    };
    let mut content = row![].align_y(Center).spacing(8);
    if let Some(handle) = &card.image {
        let image = button(iced::widget::image(handle.clone()).width(54).height(54))
            .padding(0)
            .style(|_, status| btn(Color::TRANSPARENT, TEXT, status))
            .on_press(Msg::Viewer(viewer::Input::Open(target)));
        content = content.push(image);
        if remove.is_none() {
            return container(content).padding(5).style(|_| panel(PANEL)).into();
        }
    } else {
        let kind = std::path::Path::new(&card.name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("TXT");
        content = content.push(badge(short(kind, 5).to_uppercase(), ACCENT));
    }
    content = content.push(
        column![
            text(short(&card.name, 17)).size(13).color(TEXT),
            text(size).size(12).color(MUTED)
        ]
        .spacing(3),
    );
    if let Some(msg) = remove {
        content = content.push(icon_button(Icon::Close, "Remove attachment", msg));
    }
    container(content)
        .padding([5, 8])
        .height(64)
        .align_y(Center)
        .style(|_| panel(PANEL))
        .into()
}

fn image_viewer(viewer: &viewer::Viewer) -> Ui<'_> {
    let (info, handle) = match &viewer.display {
        viewer::Display::Loading => ("Loading image…".to_owned(), None),
        viewer::Display::Preview(reason) => (reason.to_string(), viewer.card.image.as_ref()),
        viewer::Display::Full(image) => (
            format!("{} × {}", image.width, image.height),
            Some(&image.handle),
        ),
    };
    let bar = row![
        title(short(&viewer.card.name, 38), 15),
        note(info),
        horizontal_space(),
        note("Scroll to zoom · Drag to pan"),
        icon_button(
            Icon::Close,
            "Close (Esc)",
            Msg::Viewer(viewer::Input::Close)
        )
    ]
    .align_y(Center)
    .padding([8, 16])
    .spacing(14);
    let mut area = column![container(bar).style(|_| surface(PANEL, 0.))]
        .width(Fill)
        .height(Fill);
    if let Some(handle) = handle {
        area = area.push(
            iced::widget::image::viewer(handle.clone())
                .content_fit(iced::ContentFit::Contain)
                .width(Fill)
                .height(Fill)
                .min_scale(0.1)
                .max_scale(16.)
                .scale_step(0.18),
        );
    }
    container(area)
        .style(|_| surface(color!(0x0d0e10), 0.))
        .into()
}

fn message_body(content: &str, user: bool, split: bool) -> Ui<'_> {
    use iced::Length::FillPortion;
    let body = text(content)
        .size(15)
        .line_height(iced::widget::text::LineHeight::Relative(1.55))
        .color(color!(0xf0f0f1))
        .wrapping(iced::widget::text::Wrapping::WordOrGlyph)
        .shaping(iced::widget::text::Shaping::Advanced);
    if !user {
        return body.width(Fill).into();
    }
    let bubble = container(body)
        .padding([10, 16])
        .style(|_| surface(color!(0x2d2d2e), 21.));
    row![
        iced::widget::Space::with_width(FillPortion(if split { 1 } else { 3 })),
        container(bubble).align_right(FillPortion(if split { 9 } else { 7 }))
    ]
    .width(Fill)
    .into()
}
fn message_action(label: String, msg: Msg) -> Ui<'static> {
    button(text(label).size(13))
        .style(|_, s| btn(Color::TRANSPARENT, MUTED, s))
        .padding([5, 6])
        .on_press(msg)
        .into()
}
fn activity(draft: &data::Draft) -> String {
    use providers::ReplyStage::*;
    let label = match draft.stage {
        Preparing => "Preparing conversation",
        Connecting => "Connecting",
        CheckingAccount => "Checking subscription",
        OpeningSession => "Opening conversation",
        Waiting => "Waiting for reply",
        Queued => "Queued",
        Thinking => "Thinking",
        Searching => "Searching the web",
        Compacting => "Compacting context",
        Writing => "Writing reply",
        Saving => "Saving reply",
    };
    let elapsed = draft.started.elapsed();
    let dots = ["·", "··", "···"][(elapsed.as_millis() / 350 % 3) as usize];
    format!("{label}  {dots}  {}s", elapsed.as_secs())
}
pub fn status(state: &RunState) -> (&'static str, Color) {
    match state {
        RunState::Idle => ("Idle", MUTED),
        RunState::Queued => ("Queued", AMBER),
        RunState::PendingApproval { .. } => ("Pending approval", AMBER),
        RunState::Completed => ("Completed", ACCENT),
        RunState::Cancelled => ("Cancelled", MUTED),
        RunState::Failed { .. } => ("Failed", RED),
        RunState::Streaming => ("Streaming", ACCENT),
    }
}
fn surface(bg: Color, r: f32) -> container::Style {
    container::Style {
        background: Some(bg.into()),
        border: Border {
            radius: r.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
fn panel(bg: Color) -> container::Style {
    container::Style {
        border: Border {
            width: 1.,
            color: LINE,
            radius: 12.into(),
        },
        ..surface(bg, 12.)
    }
}
fn btn(bg: Color, fg: Color, status: button::Status) -> button::Style {
    let fill = match status {
        button::Status::Hovered => {
            if bg == ACCENT {
                color!(0x88f4d6)
            } else {
                LINE
            }
        }
        button::Status::Pressed => SELECTED,
        _ => bg,
    };
    button::Style {
        background: Some(fill.into()),
        text_color: fg,
        border: Border {
            radius: 7.into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
fn control(label: impl Into<String>, msg: Msg, bg: Color, fg: Color) -> Ui<'static> {
    button(text(label.into()).size(14))
        .style(move |_, s| btn(bg, fg, s))
        .padding([8, 12])
        .on_press(msg)
        .into()
}
fn action(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, ACCENT, BG)
}
fn soft(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, RAISED, TEXT)
}
fn link(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, Color::TRANSPARENT, ACCENT)
}
fn danger(label: &str, msg: Msg) -> Ui<'static> {
    control(label, msg, color!(0x38232e), RED)
}
fn tab(label: &str, msg: Msg, selected: bool) -> Ui<'static> {
    if selected {
        control(label, msg, SELECTED, ACCENT)
    } else {
        control(label, msg, Color::TRANSPARENT, MUTED)
    }
}
fn badge(label: impl Into<String>, color: Color) -> Ui<'static> {
    container(text(label.into()).size(12).color(color))
        .padding([3, 7])
        .style(move |_| surface(Color { a: 0.10, ..color }, 5.))
        .into()
}
fn title(s: impl Into<String>, size: u16) -> Ui<'static> {
    text(s.into())
        .size(size)
        .font(Font {
            weight: iced::font::Weight::Bold,
            ..Font::DEFAULT
        })
        .into()
}
fn note(s: impl Into<String>) -> Ui<'static> {
    text(s.into()).color(MUTED).size(14).into()
}
fn section(s: &str) -> Ui<'static> {
    text(s.to_uppercase()).size(12).color(MUTED).into()
}
fn field<'a>(hint: &str, s: &str, f: fn(String) -> Msg) -> Ui<'a> {
    text_input(hint, s).on_input(f).padding(10).size(15).into()
}
#[derive(Clone, Eq, PartialEq)]
struct Choice<T>(T, String);
impl<T> Display for Choice<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
fn pick<T: Clone + Eq + 'static>(
    choices: Vec<Choice<T>>,
    selected: Option<T>,
    placeholder: &'static str,
    on: impl Fn(T) -> Msg + 'static,
) -> Ui<'static> {
    let value = choices
        .iter()
        .find(|c| Some(&c.0) == selected.as_ref())
        .cloned();
    pick_list(choices, value, move |c| on(c.0))
        .style(|_, status| pick_list::Style {
            background: RAISED.into(),
            text_color: TEXT,
            placeholder_color: MUTED,
            handle_color: MUTED,
            border: Border {
                color: if matches!(status, pick_list::Status::Active) {
                    LINE
                } else {
                    ACCENT
                },
                width: 1.,
                radius: 7.into(),
            },
        })
        .placeholder(placeholder)
        .width(Fill)
        .padding(8)
        .text_size(14)
        .into()
}

// Vector mark shared by the navigation bar and the empty workspace.
struct Mark;
impl canvas::Program<Msg> for Mark {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        _: &Theme,
        b: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut f = canvas::Frame::new(renderer, Size::new(b.width + b.x, b.height + b.y));
        f.scale(b.width / 40.);
        let points = [
            Point::new(7., 22.),
            Point::new(20., 7.),
            Point::new(33., 21.),
            Point::new(21., 33.),
        ];
        for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 0), (1, 3)] {
            f.stroke(
                &canvas::Path::line(points[a], points[b]),
                canvas::Stroke::default().with_color(ACCENT).with_width(2.5),
            );
        }
        for p in points {
            f.fill(&canvas::Path::circle(p, 5.), ACCENT);
            f.fill(&canvas::Path::circle(p, 2.), BG);
        }
        vec![f.into_geometry()]
    }
}
fn mark(size: u16) -> Ui<'static> {
    canvas(Mark).width(size).height(size).into()
}
fn empty(heading: &str, description: &str, button: Ui<'static>) -> Ui<'static> {
    container(
        column![mark(64), title(heading, 25), note(description), button]
            .spacing(16)
            .align_x(Center),
    )
    .center(Fill)
    .into()
}

impl App {
    pub fn view(&self) -> Ui<'_> {
        let data = &self.feed.data;
        let head = row![
            mark(32),
            title("Agent Mesh", 21),
            iced::widget::Space::with_width(34),
            tab("Chats", Msg::Tab(Tab::Chats), self.tab == Tab::Chats),
            tab("Graph", Msg::Tab(Tab::Graph), self.tab == Tab::Graph),
            tab(
                "Logs & Diagnostics",
                Msg::Tab(Tab::Logs),
                self.tab == Tab::Logs
            ),
            horizontal_space(),
            badge(
                if self.engine.is_some() {
                    "●  Local SQLite"
                } else {
                    "Connecting…"
                },
                ACCENT
            )
        ]
        .spacing(9)
        .align_y(Center);
        let mut layout = column![container(head)
            .padding([14, 22])
            .width(Fill)
            .style(|_| surface(PANEL, 0.))]
        .spacing(1);
        if self.form.is_none() {
            if let Some((msg, err)) = &self.notice {
                layout = layout.push(
                    container(
                        row![
                            text(msg)
                                .size(14)
                                .color(if *err { RED } else { ACCENT })
                                .width(Fill),
                            soft("Retry sync", Msg::Retry),
                            link("Dismiss", Msg::CloseNotice)
                        ]
                        .align_y(Center),
                    )
                    .padding([4, 16])
                    .style(|_| surface(RAISED, 0.)),
                );
            }
        }
        let body = if self.engine.is_none() {
            container(note("Opening local database…"))
                .center(Fill)
                .into()
        } else {
            match self.tab {
                Tab::Logs => self.logs_view(),
                Tab::Graph => self.graph_view(),
                Tab::Chats => row![self.sidebar(data), self.conversations(data)]
                    .spacing(1)
                    .height(Fill)
                    .into(),
            }
        };
        let base = layout.push(body).height(Fill);
        if let Some(source) = self.limits.panel {
            return limits::popup(&self.limits, source, base);
        }
        if let Some(viewer) = &self.viewer {
            return stack![backdrop::behind_menu(base), opaque(image_viewer(viewer))].into();
        }
        if let Some(f) = &self.form {
            if let Dialog::Organize(_, anchor) | Dialog::GroupOptions(_, anchor) = f.dialog {
                let dismiss = iced::widget::mouse_area(iced::widget::Space::new(Fill, Fill))
                    .on_press(Msg::Close)
                    .on_right_press(Msg::Close)
                    .on_scroll(|_| Msg::Close)
                    .interaction(iced::mouse::Interaction::Idle);
                let menu = opaque(self.dialog(f));
                let positioned = if anchor.y > 320. {
                    container(menu)
                        .height(anchor.y - 4.)
                        .align_bottom(iced::Length::Fixed(anchor.y - 4.))
                } else {
                    container(menu)
                        .padding(iced::Padding::default().top(anchor.y + anchor.height + 4.))
                };
                return stack![
                    backdrop::behind_menu(base),
                    dismiss,
                    container(positioned).padding(iced::Padding::default().left(anchor.x))
                ]
                .into();
            }
        }
        let dialog = if let Some(p) = &self.picker {
            Some(self.import_view(p))
        } else {
            self.form.as_ref().map(|form| self.dialog(form))
        };
        if let Some(dialog) = dialog {
            let overlay = container(dialog)
                .center(Fill)
                .style(|_| surface(Color { a: 0.78, ..BG }, 0.));
            stack![backdrop::behind_menu(base), opaque(overlay)].into()
        } else {
            // Preserve the scrollable's widget tree while the menu opens and closes.
            stack![base].into()
        }
    }

    fn import_view<'a>(&self, p: &'a import::Picker) -> Ui<'a> {
        use import::{Input::*, Phase, PAGE};
        use storage::history::Source;
        let agent = self.feed.data.name(p.agent);
        let mut body = column![
            row![
                title(format!("Import {} chats", p.source.label()), 22),
                horizontal_space(),
                badge(format!("Into {}", short(agent, 30)), ACCENT)
            ].align_y(Center),
            note("Only selected text conversations are copied locally. The originals stay unchanged."),
        ].spacing(15);
        if let Some(err) = &p.error {
            body = body.push(text(err).size(14).color(RED));
        }
        let mut controls = row![].spacing(8).align_y(Center);
        if !matches!(p.phase, Phase::Saving) {
            controls = controls.push(soft("Cancel", Msg::Import(Close)));
        }
        controls = controls.push(horizontal_space());
        match &p.phase {
            Phase::Start => {
                let (hint,file)=match p.source{
                    Source::ChatGpt=>("In ChatGPT, open Settings → Data Controls → Export Data. Choose the ZIP or conversations JSON files from the export.","Choose ZIP or JSON"),
                    Source::Claude=>("In Claude Desktop, open Settings → Privacy → Export data. Choose the ZIP or conversations JSON files from the export.","Choose ZIP or JSON"),
                    Source::Antigravity=>("Read saved App, IDE and CLI chats on this device. Close active sessions first to include their latest messages. You can also pick individual conversation databases.","Choose .db files"),
                };
                body = body.push(text(hint).size(16).width(Fill));
                if p.source == Source::Antigravity {
                    controls = controls
                        .push(soft(file, Msg::Import(Files)))
                        .push(action("Find local chats", Msg::Import(Local)));
                } else {
                    controls = controls.push(action(file, Msg::Import(Files)));
                }
            }
            Phase::Reading => body = body.push(note("Reading local history…")),
            Phase::Saving => body = body.push(note("Saving selected conversations…")),
            Phase::Choose(list) => {
                let total = p.matches.len();
                let mut search = row![
                    field("Search titles…", &p.filter, |s| Msg::Import(Search(s))),
                    note(format!("{total} matches"))
                ]
                .spacing(10)
                .align_y(Center);
                if list.skipped > 0 {
                    search = search.push(note(format!("{} skipped", list.skipped)));
                }
                if p.page > 0 {
                    search = search.push(soft("Previous", Msg::Import(Page(p.page - 1))));
                }
                if (p.page + 1) * PAGE < total {
                    search = search.push(soft("Next", Msg::Import(Page(p.page + 1))));
                }
                let mut choices = column![].spacing(4);
                for &i in p.matches.iter().skip(p.page * PAGE).take(PAGE) {
                    let c = &list.chats[i];
                    let selected = p.selected.contains(&i);
                    let color = if p.preview == Some(i) { SELECTED } else { BG };
                    let label = column![
                        text(short(&c.title, 40)).size(15),
                        note(format!(
                            "{}  ·  {} messages  {}",
                            c.origin,
                            c.entries.len(),
                            c.date().unwrap_or_default()
                        ))
                    ]
                    .spacing(3)
                    .width(Fill);
                    choices = choices.push(
                        row![
                            iced::widget::checkbox("", selected)
                                .on_toggle(move |_| Msg::Import(Toggle(i)))
                                .size(18)
                                .spacing(0),
                            button(label)
                                .style(move |_, st| btn(color, TEXT, st))
                                .padding(9)
                                .width(Fill)
                                .on_press(Msg::Import(Preview(i)))
                        ]
                        .spacing(8)
                        .align_y(Center),
                    );
                }
                let mut preview = column![].spacing(8);
                if let Some((idx, chat)) = p.preview.and_then(|i| list.chats.get(i).map(|c| (i, c)))
                {
                    preview = preview.push(title(&chat.title, 16));
                    if chat.entries.len() > 6 {
                        preview = preview.push(note("Last 6 messages"));
                    }
                    for m in chat
                        .entries
                        .iter()
                        .skip(chat.entries.len().saturating_sub(6))
                    {
                        let who = if m.role == MessageRole::User {
                            "You"
                        } else {
                            "Assistant"
                        };
                        preview = preview.push(badge(who, ACCENT)).push(
                            text(short(&m.text, 800))
                                .size(14)
                                .shaping(iced::widget::text::Shaping::Advanced),
                        );
                    }
                    controls = controls.push(soft(
                        if p.selected.contains(&idx) {
                            "Deselect"
                        } else {
                            "Select chat"
                        },
                        Msg::Import(Toggle(idx)),
                    ));
                } else {
                    preview = preview.push(note("No matching conversations."));
                }
                body = body.push(search).push(
                    row![
                        scrollable(choices.width(Fill).padding([0, 12]))
                            .width(Fill)
                            .height(Fill),
                        container(scrollable(preview.width(Fill).padding(12)))
                            .style(|_| surface(BG, 10.))
                            .width(Fill)
                            .height(Fill)
                    ]
                    .spacing(10)
                    .height(320),
                );
                let n = p.selected.len();
                controls = controls.push(note(format!("{n} selected")));
                if n > 0 {
                    controls = controls.push(action("Import selected", Msg::Import(Save)));
                }
                body=body.push(note("Sending shares up to 128 KiB of recent imported text with this agent. Files and tool calls are excluded."));
            }
        }
        container(body.push(controls.width(Fill)))
            .width(870)
            .padding(22)
            .style(|_| panel(PANEL))
            .into()
    }

    fn project_menu(&self, key: &ChatGroup) -> Ui<'static> {
        let Some(group) = self.feed.data.groups.iter().find(|g| &g.key == key) else {
            return soft("Close", Msg::Close);
        };
        let (pin, to) = if group.pinned {
            ("Unpin", Placement::Projects)
        } else {
            ("Pin project", Placement::Pinned)
        };
        let item = |label: &str, msg| {
            button(text(label.to_owned()).size(14))
                .padding([7, 9])
                .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                .on_press(msg)
                .width(Fill)
        };
        container(
            column![
                container(title(short(&group.name, 22), 15)).padding([4, 9]),
                iced::widget::horizontal_rule(8),
                item(pin, Msg::MoveGroup(key.clone(), to)),
                item("Rename", Msg::Open(Dialog::RenameGroup(key.clone())))
            ]
            .spacing(2),
        )
        .padding(8)
        .width(220)
        .style(|_| panel(PANEL))
        .into()
    }

    fn chat_menu<'a>(&'a self, f: &'a Form, id: ChatId) -> Ui<'a> {
        let d = &self.feed.data;
        let (Some(chat), Some(pref)) = (d.chat(id), d.prefs.get(&id)) else {
            return soft("Close", Msg::Close);
        };
        let item = |label: &str, color: Color, msg: Msg| {
            button(text(label.to_owned()).size(14))
                .style(move |_, s| btn(Color::TRANSPARENT, color, s))
                .padding([7, 9])
                .width(Fill)
                .on_press(msg)
        };
        let mut groups = vec![
            Choice(ChatGroup::Automatic, "Automatic".into()),
            Choice(ChatGroup::Ungrouped, "Other chats".into()),
        ];
        groups.extend(d.graph.workspaces.iter().map(|w| {
            Choice(
                ChatGroup::Project(w.id),
                format!("Project · {}", short(&w.name, 20)),
            )
        }));
        groups.extend(
            d.groups
                .iter()
                .filter(|g| matches!(g.key, ChatGroup::Folder(_)))
                .map(|g| Choice(g.key.clone(), format!("Folder · {}", short(&g.name, 20)))),
        );
        let current = match &f.group {
            ChatGroup::Folder(n) if !n.is_empty() => d
                .groups
                .iter()
                .find(|g| g.rows.iter().any(|&i| d.chats[i].id == id))
                .map_or_else(|| f.group.clone(), |g| g.key.clone()),
            g => g.clone(),
        };
        groups.push(Choice(
            ChatGroup::Folder(String::new()),
            "+ New folder".into(),
        ));

        let mut menu = column![
            container(title(short(&chat.title, 27), 15)).padding([3, 9]),
            container(note(short(
                &format!(
                    "{} · {}",
                    d.name(chat.agent_id),
                    pref.model.as_ref().map_or("Default model", |m| &m.0)
                ),
                30
            )))
            .padding([0, 9]),
            iced::widget::horizontal_rule(9),
            item(
                if pref.pinned { "Unpin" } else { "Pin chat" },
                TEXT,
                Msg::Pin(id, !pref.pinned)
            ),
            item("Rename", TEXT, Msg::Open(Dialog::Chat(Some(id)))),
            container(section("Group in sidebar")).padding([4, 9]),
            pick(groups, Some(current), "Choose group", Msg::ChooseGroup)
        ]
        .spacing(2);
        if matches!(&f.group, ChatGroup::Folder(name) if name.is_empty()) {
            menu = menu.push(
                row![
                    text_input("Folder name", &f.name)
                        .on_input(Msg::Name)
                        .on_submit(Msg::Save)
                        .size(14)
                        .padding(8),
                    action("Save", Msg::Save)
                ]
                .spacing(5),
            );
        }
        if let Some((error, true)) = &self.notice {
            menu = menu.push(text(error).color(RED).size(13));
        }
        menu = menu.push(iced::widget::horizontal_rule(8)).push(item(
            "Delete chat",
            RED,
            Msg::Open(Dialog::Remove(Entity::Chat(id))),
        ));
        container(scrollable(container(menu).padding(9)))
            .width(274)
            .max_height(306)
            // Tiny Skia redraws a blurred shadow outside partial damage regions.
            .style(|_| panel(PANEL))
            .into()
    }

    fn dialog<'a>(&'a self, f: &'a Form) -> Ui<'a> {
        let (name, submit) = match f.dialog {
            Dialog::Organize(id, _) => return self.chat_menu(f, id),
            Dialog::GroupOptions(ref key, _) => return self.project_menu(key),
            Dialog::RenameGroup(ChatGroup::Folder(_)) => ("Rename folder", "Rename"),
            Dialog::RenameGroup(_) => ("Rename project", "Rename"),
            Dialog::Project => ("New project", "Create project"),
            Dialog::Agent(None) => ("New agent", "Create agent"),
            Dialog::Agent(Some(_)) => ("Edit agent", "Save changes"),
            Dialog::Chat(None) => ("New chat", "Create chat"),
            Dialog::Chat(Some(_)) => ("Rename chat", "Rename"),
            Dialog::Remove(_) => ("Confirm deletion", "Delete"),
        };
        let mut fields = column![title(name, 23)].spacing(12);
        let remove = matches!(f.dialog, Dialog::Remove(_));
        if let Dialog::Remove(entity) = f.dialog {
            let d = &self.feed.data;
            let item = match entity {
                Entity::Workspace(id) => d
                    .graph
                    .workspaces
                    .iter()
                    .find(|w| w.id == id)
                    .map_or("project", |w| w.name.as_str()),
                Entity::Agent(id) => d.name(id),
                Entity::Chat(id) => d.chat(id).map_or("chat", |c| c.title.as_str()),
                Entity::Edge(_) => "connection",
            };
            fields = fields.push(text(format!(
                "Delete “{item}” and its dependent records? This cannot be undone."
            )));
        } else {
            fields = fields.push(
                text_input("Name", &f.name)
                    .padding(11)
                    .on_input(Msg::Name)
                    .on_submit(Msg::Save),
            );
        }
        if matches!(f.dialog, Dialog::Agent(_)) {
            fields = fields.push(section("Provider")).push(
                row([
                    ProviderKind::Antigravity,
                    ProviderKind::ChatGpt,
                    ProviderKind::Gemini,
                    ProviderKind::ClaudeDesktop,
                ]
                .into_iter()
                .map(|p| tab(provider(p), Msg::Provider(p), p == f.provider)))
                .spacing(4),
            );
            if f.provider == ProviderKind::Antigravity {
                fields = fields
                    .push(section("Local bridge URL"))
                    .push(field("Local endpoint", &f.endpoint, Msg::Endpoint))
                    .push(note("Leave blank to use AGENT_MESH_ANTIGRAVITY_URL."));
            } else if !matches!(f.channel, AuthChannel::Subscription | AuthChannel::OAuth) {
                fields = fields.push(note(
                    "Existing connection retained. Choose the provider again to use its default sign-in.",
                ));
            }
            fields = fields.push(section("System prompt")).push(
                text_editor(&f.system)
                    .height(110)
                    .size(15)
                    .on_action(Msg::System),
            );
        }
        if let Some((n, _)) = &self.notice {
            fields = fields.push(text(n).color(RED).size(14));
        }
        fields = fields.push(
            row![
                horizontal_space(),
                soft("Cancel", Msg::Close),
                if self.saving {
                    note("Saving…")
                } else if remove {
                    danger(submit, Msg::Save)
                } else {
                    action(submit, Msg::Save)
                }
            ]
            .spacing(10)
            .align_y(Center),
        );
        container(scrollable(container(fields).padding(24)))
            .width(505)
            .max_height(640)
            .style(|_| panel(PANEL))
            .into()
    }

    fn conversations<'a>(&'a self, d: &'a Data) -> Ui<'a> {
        let s = d.selection;
        if s.project.is_none() {
            return empty(
                "Start your first project",
                "Group agents, keep separate chats and connect their replies.",
                action("+  Create project", Msg::Open(Dialog::Project)),
            );
        }
        let Some(agent) = s.agent else {
            return empty(
                "Add an agent",
                "Connect Antigravity, ChatGPT or Claude Desktop.",
                action("+  New agent", Msg::Open(Dialog::Agent(None))),
            );
        };
        let mut contents = column![].height(Fill).width(Fill).spacing(10);
        let neighbors = d.neighbors(agent);
        let heading = s
            .chat
            .and_then(|id| d.chat(id))
            .map_or(d.name(agent), |c| c.title.as_str());
        let mut tools = row![title(
            short(heading, if s.split.is_some() { 19 } else { 38 }),
            20
        )]
        .align_y(Center)
        .spacing(9);
        if let Some(id) = s.chat {
            let pinned = d.prefs.get(&id).is_some_and(|p| p.pinned);
            tools = tools.push(icon_button(
                Icon::Pin,
                if pinned { "Unpin chat" } else { "Pin chat" },
                Msg::Pin(id, !pinned),
            ));
        }
        tools = tools.push(horizontal_space());
        if let Some(split) = s.split {
            let peers = d
                .chats
                .iter()
                .filter(|c| neighbors.contains(&c.agent_id))
                .map(|c| {
                    Choice(
                        c.id,
                        format!(
                            "{} / {}",
                            short(d.name(c.agent_id), 14),
                            short(&c.title, 20)
                        ),
                    )
                })
                .collect();
            tools = tools
                .push(
                    container(pick(peers, Some(split), "Linked chat", |id| {
                        Msg::Split(Some(id))
                    }))
                    .width(285),
                )
                .push(soft("Single View", Msg::Split(None)));
        } else if let Some(peer) = d
            .chats
            .iter()
            .filter(|c| neighbors.contains(&c.agent_id))
            .max_by_key(|c| (c.created_at, c.id.0))
        {
            tools = tools.push(soft("Split View", Msg::Split(Some(peer.id))));
        } else if neighbors.is_empty() {
            tools = tools.push(soft("Link agents for Split View", Msg::Tab(Tab::Graph)));
        } else {
            let choices = d
                .graph
                .nodes
                .iter()
                .filter(|n| neighbors.contains(&n.agent.id))
                .map(|n| {
                    Choice(
                        n.agent.id,
                        format!("New chat · {}", short(&n.agent.name, 22)),
                    )
                })
                .collect();
            tools = tools.push(
                container(pick(choices, None, "Split View · New chat", |id| {
                    Msg::Run(Action::NewSplit(id))
                }))
                .width(245),
            );
        }
        contents = contents.push(tools);
        if !d.graph.pending_approvals.is_empty() {
            let mut approvals = column![].spacing(5);
            for p in &d.graph.pending_approvals {
                let source = p.source_message_id;
                let edge = p.edge_id;
                let ws = d.agent(p.source_agent_id).map(|a| a.workspace_id);
                let jump = Msg::Select(Selection {
                    project: ws,
                    agent: Some(p.source_agent_id),
                    chat: Some(p.source_chat_id),
                    split: None,
                });
                approvals = approvals.push(
                    container(
                        row![
                            badge("Approval", AMBER),
                            link(
                                format!(
                                    "{} → {}",
                                    short(d.name(p.source_agent_id), 18),
                                    short(d.name(p.target_agent_id), 18)
                                ),
                                jump
                            ),
                            horizontal_space(),
                            action(
                                "Approve",
                                Msg::Run(Action::Approve(
                                    source,
                                    edge,
                                    d.visible_target(p.target_agent_id)
                                ))
                            ),
                            danger("Reject", Msg::Run(Action::Reject(source, edge)))
                        ]
                        .spacing(8)
                        .align_y(Center),
                    )
                    .padding(7)
                    .style(|_| panel(PANEL)),
                );
            }
            contents = contents.push(container(scrollable(approvals)).max_height(118));
        }
        let mut panes = row![self.pane(d, agent, s.chat)].spacing(12).height(Fill);
        if let Some(c) = s.split.and_then(|id| d.chat(id)) {
            panes = panes.push(self.pane(d, c.agent_id, Some(c.id)));
        }
        container(contents.push(panes))
            .padding(16)
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn pane<'a>(&'a self, d: &'a Data, agent: AgentId, chat: Option<ChatId>) -> Ui<'a> {
        let Some(a) = d.agent(agent) else {
            return note("Agent unavailable");
        };
        let mut models = if a.auth_mode.channel() == AuthChannel::OAuth {
            Vec::new()
        } else {
            vec![Choice(None, "Default model".into())]
        };
        if let Some(list) = d.models.get(&agent) {
            models.extend(
                list.iter()
                    .map(|m| Choice(Some(m.model_id.clone()), short(&m.display_name, 54))),
            );
        }
        let selected_model = chat.and_then(|id| d.model(id));
        if let Some(id) = selected_model {
            if !models.iter().any(|c| c.0.as_ref() == Some(id)) {
                models.push(Choice(Some(id.clone()), short(&id.0, 54)));
            }
        }
        let heading = chat.and_then(|id| d.chat(id)).map_or_else(
            || a.name.to_owned(),
            |c| format!("{} / {}", short(&a.name, 18), short(&c.title, 26)),
        );
        let mut buttons = row![
            soft("Refresh Models", Msg::Run(Action::Models(agent))),
            soft("Health", Msg::Run(Action::Health(agent)))
        ]
        .spacing(5);
        if let Some(login) = self.signing_in.get(&agent) {
            buttons = row![note(login_status(login.stage, a.provider_kind))]
                .spacing(8)
                .align_y(Center);
            if login.stage == LoginStage::Browser {
                buttons = buttons.push(soft("Cancel", Msg::CancelLogin(agent)));
            }
        } else if matches!(
            a.auth_mode.channel(),
            AuthChannel::OAuth | AuthChannel::Subscription
        ) {
            let login = action("Login", Msg::Run(Action::Login(agent)));
            let login: Ui<'_> = if a.provider_kind == ProviderKind::ClaudeDesktop {
                iced::widget::tooltip(
                    login,
                    text("Claude Code requires Pro, Max or Ultra. Claude Free is unsupported.")
                        .size(13),
                    iced::widget::tooltip::Position::Bottom,
                )
                .padding(8)
                .style(|_| panel(RAISED))
                .into()
            } else {
                login
            };
            buttons = buttons
                .push(login)
                .push(soft("Logout", Msg::Run(Action::Logout(agent))));
        } else if a.auth_mode.channel() == AuthChannel::WebSubscription {
            buttons = buttons.push(soft("Login in Chrome", Msg::Run(Action::Login(agent))));
        }
        let state = d
            .graph
            .nodes
            .iter()
            .find(|node| node.agent.id == agent)
            .map(|n| status(&n.state))
            .unwrap_or(("Idle", MUTED));
        let mut layout = column![].spacing(9);
        if d.selection.split.is_some() {
            layout = layout.push(title(heading, 16)).push(buttons.wrap());
        } else {
            layout = layout.push(
                row![
                    badge(short(&a.name, 18), ACCENT),
                    badge(state.0, state.1),
                    horizontal_space(),
                    buttons.wrap()
                ]
                .spacing(8)
                .align_y(Center),
            );
        }
        if let Some(id) = chat {
            let mut feed = column![].spacing(17).padding([24, 14]).max_width(820);
            if let Some(history) = d.history.get(&id) {
                if history.is_empty() {
                    feed = feed.push(note("Send a message to start this conversation."));
                }
                let outgoing: Vec<_> = d
                    .graph
                    .edges
                    .iter()
                    .filter(|e| e.source_agent_id == agent && e.mode == EdgeMode::Manual)
                    .collect();
                // Keep shaping costs bounded while an imported conversation streams.
                const PAGE_SIZE: usize = 60;
                let limit = self.history_pages.get(&id).copied().unwrap_or(1) * PAGE_SIZE;
                let start = history.len().saturating_sub(limit);
                if start > 0 {
                    feed = feed.push(soft(
                        format!("Show earlier messages · {start} remaining"),
                        Msg::Earlier(id),
                    ));
                }
                for m in &history[start..] {
                    let user = m.role == MessageRole::User;
                    let mut body = column![]
                        .width(Fill)
                        .spacing(7)
                        .align_x(iced::Alignment::End);
                    if let Some(cards) = d.attachments.get(&m.id) {
                        body =
                            body.push(
                                iced::widget::Row::with_children(cards.iter().enumerate().map(
                                    |(i, card)| file_card(card, viewer::Target::Sent(m.id, i)),
                                ))
                                .spacing(6)
                                .wrap(),
                            );
                    }
                    if !m.content.is_empty() {
                        body = body.push(message_body(
                            self.feed.displayed(m),
                            user,
                            d.selection.split.is_some(),
                        ));
                    }
                    let links = d.links.get(&m.id).map(Vec::as_slice).unwrap_or_default();
                    let mut badges = row![].spacing(5);
                    let mut show = false;
                    let mut delivered = HashSet::new();
                    for l in links {
                        let (who, where_to, prefix) = if l.source == m.id {
                            delivered.insert(l.edge);
                            (l.target_agent, l.target_chat, "→ Sent to")
                        } else {
                            (l.source_agent, l.source_chat, "← From")
                        };
                        let selection = Selection {
                            project: d.agent(who).map(|ag| ag.workspace_id),
                            agent: Some(who),
                            chat: Some(where_to),
                            split: None,
                        };
                        badges = badges.push(message_action(
                            format!("{prefix} {}", short(d.name(who), 22)),
                            Msg::Select(selection),
                        ));
                        show = true;
                    }
                    if links.is_empty() && matches!(m.origin, MessageOrigin::Forwarded { .. }) {
                        badges = badges.push(note("← Source removed"));
                        show = true;
                    }
                    if m.role == MessageRole::Assistant {
                        for e in &outgoing {
                            if !delivered.contains(&e.id) {
                                badges = badges.push(message_action(
                                    format!("Forward → {}", short(d.name(e.target_agent_id), 16)),
                                    Msg::Run(Action::Forward(
                                        m.id,
                                        e.id,
                                        d.visible_target(e.target_agent_id),
                                    )),
                                ));
                                show = true;
                            }
                        }
                    }
                    let side = if user {
                        iced::Alignment::End
                    } else {
                        iced::Alignment::Start
                    };
                    let mut footer = container(badges.wrap()).width(Fill).align_x(side);
                    if show {
                        let padding = iced::Padding::default();
                        footer = footer.padding(if user {
                            padding.right(34)
                        } else {
                            padding.left(34)
                        });
                    }
                    let content = column![body, row![iced::widget::Space::new(0, 26), footer]]
                        .spacing(4)
                        .width(Fill);
                    if m.content.is_empty() {
                        feed = feed.push(content);
                        continue;
                    }
                    let copy = button(icon(Icon::Copy, MUTED))
                        .padding(4)
                        .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                        .on_press(Msg::Copy(Arc::clone(m)));
                    let copy = container(copy).width(Fill).align_x(side).align_bottom(Fill);
                    feed = feed.push(iced::widget::hover(content, copy));
                }
            }
            for draft in self.feed.drafts.values().filter(|d| d.chat == id) {
                let mut reply = column![].width(Fill).spacing(14);
                if !draft.visible().is_empty() {
                    reply = reply.push(message_body(
                        draft.visible(),
                        false,
                        d.selection.split.is_some(),
                    ));
                }
                reply = reply.push(text(activity(draft)).size(14).color(color!(0x929499)));
                feed = feed.push(reply);
            }
            let input = self.inputs.get(&id).map_or("", String::as_str);
            let composer = text_input("Write a message…", input)
                .size(15)
                .padding([8, 4])
                .on_input(move |v| Msg::Input(id, v))
                .on_paste(move |s| Msg::Paste(id, s))
                .on_submit(Msg::Send(id))
                .style(|_, _| text_input::Style {
                    background: Color::TRANSPARENT.into(),
                    border: Border::default(),
                    icon: MUTED,
                    placeholder: color!(0xa6a7ad),
                    value: TEXT,
                    selection: SELECTED,
                });
            let saving = self.nav.saving_models.contains(&id);
            let model = if saving {
                note("Saving model…")
            } else if d.active(id) {
                note(short(selected_model.map_or("Default model", |m| &m.0), 20))
            } else {
                model::picker(id, models, selected_model)
            };
            let sending = self.sending.contains(&id);
            let draft = self.attachments.drafts.get(&id);
            let loading = draft.is_some_and(|d| d.loading > 0);
            let has_files = draft.is_some_and(|d| !d.files.is_empty());
            let send = if d.active(id) {
                button(icon(Icon::Stop, BG)).on_press(Msg::Run(Action::Cancel(id)))
            } else {
                button(icon(Icon::Send, BG)).on_press_maybe(
                    (!saving && !sending && !loading && (has_files || !input.trim().is_empty()))
                        .then_some(Msg::Send(id)),
                )
            }
            .padding(8)
            .style(|_, st| button::Style {
                background: Some(
                    match st {
                        button::Status::Hovered => ACCENT,
                        button::Status::Disabled => color!(0x81848a),
                        _ => Color::WHITE,
                    }
                    .into(),
                ),
                border: Border {
                    radius: 18.into(),
                    ..Border::default()
                },
                ..Default::default()
            });
            let menu = icon_button(
                Icon::Plus,
                "Attach files or images",
                Msg::Attach(attachments::Input::Begin(
                    Some(id),
                    attachments::Source::Picker,
                )),
            );
            let controls: Ui<'_> = if d.selection.split.is_some() {
                column![
                    composer,
                    row![
                        menu,
                        horizontal_space(),
                        container(model).max_width(226),
                        send
                    ]
                    .align_y(Center)
                    .spacing(5)
                ]
                .into()
            } else {
                row![menu, composer, container(model).max_width(328), send]
                    .align_y(Center)
                    .spacing(6)
                    .into()
            };
            let drop_here = self.attachments.dragging && self.attachment_target() == Some(id);
            let mut strip = column![].spacing(4);
            if let Some(draft) = draft.filter(|_| has_files) {
                let cards = iced::widget::Row::with_children(
                    draft
                        .cards
                        .iter()
                        .enumerate()
                        .map(|(i, card)| file_card(card, viewer::Target::Draft(id, i))),
                )
                .align_y(Center)
                .spacing(6)
                .padding([4, 2]);
                strip = strip.push(
                    scrollable(cards).direction(scrollable::Direction::Horizontal(
                        scrollable::Scrollbar::default().width(3).scroller_width(3),
                    )),
                );
            }
            if drop_here {
                strip = strip.push(badge("Drop files here to attach", ACCENT));
            } else if loading {
                strip = strip.push(note("Preparing attachments…"));
            }
            let bar = container(column![strip, controls])
                .width(Fill)
                .padding([8, 10])
                .style(move |_| {
                    if drop_here {
                        panel(SELECTED)
                    } else {
                        surface(color!(0x383a3f), 23.)
                    }
                });
            layout = layout
                .push(
                    scrollable(container(feed.width(Fill)).center_x(Fill))
                        .anchor_bottom()
                        .height(Fill),
                )
                .push(container(container(bar).max_width(828)).center_x(Fill));
        } else {
            layout = layout.push(empty(
                "No chats yet",
                "Start an isolated conversation.",
                action("+  Chat", Msg::Open(Dialog::Chat(None))),
            ));
        }
        let pane = container(layout)
            .width(Fill)
            .height(Fill)
            .padding(if d.selection.split.is_some() { 12 } else { 0 })
            .style(move |_| {
                if d.selection.split.is_some() {
                    panel(BG)
                } else {
                    surface(BG, 0.)
                }
            });
        if let Some(id) = chat.filter(|_| d.selection.split.is_some()) {
            iced::widget::mouse_area(pane)
                .on_enter(Msg::Attach(attachments::Input::Over(id)))
                .into()
        } else {
            pane.into()
        }
    }

    fn graph_view(&self) -> Ui<'_> {
        let d = &self.feed.data;
        let g = &self.graph;
        let editor = &g.editor;
        let mut toolbar = row![title("Agent graph", 20)].spacing(10).align_y(Center);
        if let Some(ws) = d.selection.project {
            toolbar = toolbar.push(tab(
                "Current Project",
                Msg::Scope(GraphScope::Project(ws)),
                g.scope == GraphScope::Project(ws),
            ));
        }
        toolbar = toolbar
            .push(tab(
                "All Projects",
                Msg::Scope(GraphScope::AllProjects),
                g.scope == GraphScope::AllProjects,
            ))
            .push(horizontal_space())
            .push(note("Drag to pan  ·  Scroll to zoom"))
            .push(soft("Fit", Msg::Camera(None)));
        let projects: HashMap<_, _> = d
            .graph
            .workspaces
            .iter()
            .map(|w| (w.id, w.name.as_str()))
            .collect();
        let agents: Vec<_> = d
            .graph
            .nodes
            .iter()
            .filter(|n| g.visible(Some(n.agent.workspace_id)))
            .map(|n| {
                let ws = projects
                    .get(&n.agent.workspace_id)
                    .copied()
                    .unwrap_or_default();
                Choice(
                    n.agent.id,
                    format!("{} / {}", short(ws, 12), short(&n.agent.name, 18)),
                )
            })
            .collect();
        let mut side = column![
            row![
                title(
                    if editor.id.is_some() {
                        "Edit connection"
                    } else {
                        "New connection"
                    },
                    18
                ),
                horizontal_space(),
                link("Reset", Msg::EditEdge(None))
            ]
            .align_y(Center),
            section("Source agent"),
            pick(agents.clone(), editor.source, "From", Msg::Source),
            section("Target agent"),
            pick(agents, editor.target, "To", Msg::Target),
            section("Delivery"),
            row![
                tab(
                    "Manual",
                    Msg::Mode(EdgeMode::Manual),
                    editor.mode == EdgeMode::Manual
                ),
                tab(
                    "Approval",
                    Msg::Mode(EdgeMode::RequireApproval),
                    editor.mode == EdgeMode::RequireApproval
                ),
                tab(
                    "Auto",
                    Msg::Mode(EdgeMode::Auto { max_hops: 3 }),
                    matches!(editor.mode, EdgeMode::Auto { .. })
                )
            ]
            .spacing(4),
        ]
        .spacing(10);
        if matches!(editor.mode, EdgeMode::Auto { .. }) {
            side = side
                .push(section("Max hops"))
                .push(field("1–255", &editor.hops, Msg::Hops));
        }
        side = side
            .push(section("Transform template"))
            .push(field("Optional", &editor.template, Msg::Template))
            .push(note("Use {{source_agent}} and {{content}}."));
        let mut save = row![action(
            if editor.id.is_some() {
                "Save changes"
            } else {
                "Connect agents"
            },
            Msg::SaveEdge
        )]
        .spacing(8);
        if let Some(id) = editor.id {
            save = save.push(danger(
                "Delete",
                Msg::Open(Dialog::Remove(Entity::Edge(id))),
            ));
        }
        side = side
            .push(save)
            .push(iced::widget::horizontal_rule(10))
            .push(section("Connections"));
        for edge in d.graph.edges.iter().filter(|e| g.visible(e.workspace_id)) {
            let (label, c) = graph::label(edge.mode);
            let name = format!(
                "{} → {}",
                short(d.name(edge.source_agent_id), 13),
                short(d.name(edge.target_agent_id), 13)
            );
            side = side.push(
                button(column![text(name).size(14), text(label).size(12).color(c)].spacing(4))
                    .width(Fill)
                    .padding(9)
                    .style(|_, s| btn(RAISED, TEXT, s))
                    .on_press(Msg::EditEdge(Some(edge.id))),
            );
        }
        let board = graph::Board::new(d, g);
        let stage: Ui<'_> = if board.positions.is_empty() {
            empty(
                "No agents",
                "Add agents in Chats to connect them here.",
                soft("Open Chats", Msg::Tab(Tab::Chats)),
            )
        } else {
            // The upper stack layer clips canvas primitives and labels during pan.
            stack![
                iced::widget::Space::new(Fill, Fill),
                canvas(board).width(Fill).height(Fill)
            ]
            .into()
        };
        column![
            container(toolbar).padding([12, 18]),
            row![
                container(stage).width(Fill).height(Fill).clip(true),
                container(scrollable(container(side).width(Fill).padding(16)))
                    .width(310)
                    .height(Fill)
                    .style(|_| surface(PANEL, 0.))
            ]
            .height(Fill)
        ]
        .into()
    }
    fn logs_view(&self) -> Ui<'_> {
        let chrome = self
            .diagnostics
            .chrome
            .as_ref()
            .map_or_else(|| "Not found".into(), |p| p.display().to_string());
        let mut bar = row![].spacing(8).align_y(Center);
        for file in ["info.log", "warning.log", "error.log"] {
            bar = bar.push(tab(file, Msg::Logs(file, self.limit), file == self.file));
        }
        let file = self.file;
        bar = bar
            .push(horizontal_space())
            .push(note("Lines"))
            .push(
                pick_list([50, 100, 250, 500, 1000], Some(self.limit), move |n| {
                    Msg::Logs(file, n)
                })
                .text_size(14),
            )
            .push(action("Refresh", Msg::Logs(self.file, self.limit)));
        let statuses = row(self.diagnostics.connections.iter().map(|(kind, ok)| {
            badge(
                format!(
                    "{} · {}",
                    provider(*kind),
                    match (*kind, *ok) {
                        (ProviderKind::ChatGpt, true) => "Configured",
                        (ProviderKind::ChatGpt, false) => "Setup needed",
                        (_, true) => "CLI installed",
                        (_, false) => "Install on Login",
                    }
                ),
                if *ok { ACCENT } else { AMBER },
            )
        }))
        .spacing(6);
        let diag=column![
            title("Environment",18),
            row![section("OAuth"),text(self.diagnostics.oauth_path.display().to_string()).size(15)].spacing(18),
            statuses,
            row![section("Chrome"),text(chrome).size(15)].spacing(18).align_y(Center),
            note("Set AGENT_MESH_CHROME_PATH to the Google Chrome executable if detection fails."),
            row![section("App data"),text(self.path.display().to_string()).size(15)].spacing(18),
            row![section("Selectors"),text(self.path.join("chrome_selectors.json").display().to_string()).size(15)].spacing(18),
            note("Set AGENT_MESH_ANTIGRAVITY_URL for the local bridge when the agent endpoint is blank.")
        ].spacing(9);
        let lines = if self.diagnostics.lines.is_empty() {
            "No entries in this log."
        } else {
            &self.diagnostics.lines
        };
        column![
            container(diag)
                .padding(18)
                .width(Fill)
                .style(|_| panel(PANEL)),
            bar,
            container(
                scrollable(text(lines).size(14).font(Font::MONOSPACE).width(Fill))
                    .anchor_bottom()
                    .height(Fill)
            )
            .padding(14)
            .style(|_| panel(PANEL))
            .width(Fill)
            .height(Fill)
        ]
        .padding(22)
        .spacing(16)
        .into()
    }
}
