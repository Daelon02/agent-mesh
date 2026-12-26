use super::*;
mod backdrop;
mod budget;
mod commands;
pub(crate) mod drag;
mod inbox;
mod inspector;
pub(crate) mod limits;
pub(crate) mod markdown;
mod math;
mod preview;
mod selectable;
mod syntax;
pub(crate) use inspector::InspectorTab;
mod extensions;
mod knowledge;
mod model;
mod preferences;
mod rail;
mod shell;
mod surface;
mod transcript;
mod usage;
use iced::{
    color,
    widget::{
        button, canvas, column, container, opaque, pick_list, row, scrollable,
        space::horizontal as horizontal_space, stack, text, text_editor, text_input,
    },
    Alignment::Center,
    Border, Color, Element, Fill, Font, Theme,
};
use rail::{icon, icon_button, Icon};
use std::fmt::Display;
use surface::surface_canvas;
pub(crate) type Ui<'a> = Element<'a, Msg>;
pub const ACCENT: Color = color!(0x5eead4);
pub const MUTED: Color = color!(0x8e93a0);
pub const TEXT: Color = color!(0xeceef2);
pub const PANEL: Color = color!(0x1e2026);
pub const LINE: Color = color!(0x2a2d35);
pub const AMBER: Color = color!(0xf5b962);
pub const MANUAL: Color = color!(0x9ea3ff);
const RED: Color = color!(0xff8992);
const BG: Color = color!(0x111215);
const RAIL: Color = color!(0x141519);
const SIDE: Color = color!(0x17181c);
const RAISED: Color = color!(0x252830);
const SELECTED: Color = RAISED;
const COMPOSER: Color = color!(0x1d1f25);

pub fn palette(preset: ThemePreset) -> iced::theme::Palette {
    let (background, primary) = match preset {
        ThemePreset::GraphiteTeal => (BG, ACCENT),
        ThemePreset::ObsidianAmber => (color!(0x110f0e), color!(0xffba69)),
        ThemePreset::MinimalMono => (color!(0x101010), color!(0xf1f1f1)),
        ThemePreset::Nord => (color!(0x202738), color!(0x88c0ed)),
    };
    iced::theme::Palette {
        background,
        primary,
        text: TEXT,
        success: primary,
        warning: AMBER,
        danger: RED,
    }
}

fn tint(theme: &Theme, color: Color) -> Color {
    if color == ACCENT {
        theme.palette().primary
    } else if color == BG {
        theme.palette().background
    } else {
        color
    }
}

// A fractional one-pixel menu border is clipped on incremental Tiny Skia
// repaints at non-integer display scales. Inset the hover fill by two pixels.
fn menu_style(theme: &Theme) -> iced::widget::overlay::menu::Style {
    iced::widget::overlay::menu::Style {
        border: Border {
            width: 2.,
            color: LINE,
            ..Border::default()
        },
        ..iced::widget::overlay::menu::default(theme)
    }
}

pub fn theme(preset: ThemePreset) -> Theme {
    Theme::custom_with_fn(format!("{preset:?}"), palette(preset), |palette| {
        let mut theme = iced::theme::palette::Extended::generate(palette);
        theme.background.weak.color = PANEL;
        theme.background.strong.color = LINE;
        theme.secondary.base.color = RAISED;
        theme.primary.strong.color = RAISED;
        theme.primary.strong.text = palette.primary;
        theme
    })
}
pub fn short(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s.into()
    }
}
pub fn agent_provider(a: &AgentConfig) -> &'static str {
    match (&a.auth_mode, a.provider_kind) {
        (AuthMode::ApiKey { .. }, ProviderKind::ChatGpt) => "OpenAI · API",
        (AuthMode::ApiKey { .. }, ProviderKind::Gemini) => "Gemini · API",
        (AuthMode::ApiKey { .. }, ProviderKind::ClaudeDesktop) => "Anthropic · API",
        _ => provider(a.provider_kind),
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
fn login_status(lang: UiLanguage, stage: LoginStage, kind: ProviderKind) -> String {
    let cli = if kind == ProviderKind::Gemini {
        "Antigravity CLI"
    } else {
        "Claude Code"
    };
    match stage {
        LoginStage::CheckingClient => localized!(lang, "Checking {cli}…", "Перевіряємо {cli}…"),
        LoginStage::DownloadPercent(n) => localized!(
            lang,
            "Downloading {cli} · {n}%",
            "Завантажуємо {cli} · {n}%"
        ),
        LoginStage::Downloading => localized!(lang, "Downloading {cli}…", "Завантажуємо {cli}…"),
        LoginStage::Verifying => localized!(
            lang,
            "Verifying and installing {cli}…",
            "Перевіряємо та встановлюємо {cli}…"
        ),
        LoginStage::Browser if kind == ProviderKind::ClaudeDesktop => {
            lang.tr("Claude Code · Pro, Max or Ultra required").into()
        }
        LoginStage::Browser => lang.tr("Waiting for browser sign-in…").into(),
        LoginStage::CheckingAccount => lang.tr("Checking subscription…").into(),
        LoginStage::LoadingModels => lang.tr("Loading models…").into(),
    }
}
fn file_card(lang: UiLanguage, card: &attachments::Card, target: viewer::Target) -> Ui<'static> {
    let remove = match target {
        viewer::Target::Draft(id, index) => {
            Some(Msg::Attach(attachments::Input::Remove(id, index)))
        }
        viewer::Target::Sent(..) => None,
    };
    let size = if card.size >= 1024 * 1024 {
        localized!(lang, "{:.1} MB", "{:.1} МБ", card.size as f32 / 1_048_576.)
    } else {
        localized!(lang, "{} KB", "{} КБ", card.size.div_ceil(1024))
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
        content = content.push(icon_button(Icon::Close, lang.tr("Remove attachment"), msg));
    }
    container(content)
        .padding([5, 8])
        .height(64)
        .align_y(Center)
        .style(|_| panel(PANEL))
        .into()
}

fn image_viewer(lang: UiLanguage, viewer: &viewer::Viewer) -> Ui<'_> {
    let (info, handle) = match &viewer.display {
        viewer::Display::Loading => (lang.tr("Loading image…").to_owned(), None),
        viewer::Display::Preview(reason) => {
            (lang.tr(reason).to_owned(), viewer.card.image.as_ref())
        }
        viewer::Display::Full(image) => (
            format!("{} × {}", image.width, image.height),
            Some(&image.handle),
        ),
    };
    let bar = row![
        title(short(&viewer.card.name, 38), 15),
        note(info),
        horizontal_space(),
        note(lang.tr("Scroll to zoom · Drag to pan")),
        icon_button(
            Icon::Close,
            lang.tr("Close (Esc)"),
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
        .style(|theme: &Theme| surface(theme.palette().background, 0.))
        .into()
}

fn message_body(body: Ui<'static>, user: bool, split: bool) -> Ui<'static> {
    use iced::Length::FillPortion;
    if !user {
        return body;
    }
    let bubble = container(body)
        .padding([10, 16])
        .style(|_| surface(PANEL, 21.));
    row![
        iced::widget::Space::new().width(FillPortion(if split { 1 } else { 3 })),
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
fn stage_name(lang: UiLanguage, stage: providers::ReplyStage) -> &'static str {
    use providers::ReplyStage::*;
    match stage {
        Preparing => lang.tr("Preparing conversation"),
        Connecting => lang.tr("Connecting"),
        CheckingAccount => lang.tr("Checking subscription"),
        OpeningSession => lang.tr("Opening conversation"),
        Waiting => lang.tr("Waiting for reply"),
        Queued => lang.tr("Queued"),
        Thinking => lang.tr("Thinking"),
        Searching => lang.tr("Searching the web"),
        Compacting => lang.tr("Compacting context"),
        Writing => lang.tr("Writing reply"),
        Saving => lang.tr("Saving reply"),
    }
}

fn activity(lang: UiLanguage, draft: &data::Draft) -> String {
    let label = stage_name(lang, draft.stage);
    let elapsed = draft.started.elapsed();
    let dots = ["·", "··", "···"][(elapsed.as_millis() / 350 % 3) as usize];
    localized!(
        lang,
        "{label}  {dots}  {}s",
        "{label}  {dots}  {} с",
        elapsed.as_secs()
    )
}
pub fn status(lang: UiLanguage, state: &RunState) -> (&'static str, Color) {
    match state {
        RunState::Idle => (lang.tr("Idle"), MUTED),
        RunState::Queued => (lang.tr("Queued"), AMBER),
        RunState::PendingApproval { .. } => (lang.tr("Pending approval"), AMBER),
        RunState::Completed => (lang.tr("Completed"), ACCENT),
        RunState::Cancelled => (lang.tr("Cancelled"), MUTED),
        RunState::Failed { .. } => (lang.tr("Failed"), RED),
        RunState::Streaming => (lang.tr("Streaming"), ACCENT),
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
            if bg == ACCENT || fg == BG {
                TEXT
            } else {
                RAISED
            }
        }
        button::Status::Pressed if fg == BG => MUTED,
        button::Status::Pressed => LINE,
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
        .style(move |theme, s| btn(tint(theme, bg), tint(theme, fg), s))
        .padding([8, 12])
        .on_press(msg)
        .into()
}
fn action(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, ACCENT, BG)
}
fn soft(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, PANEL, TEXT)
}
fn link(label: impl Into<String>, msg: Msg) -> Ui<'static> {
    control(label, msg, Color::TRANSPARENT, ACCENT)
}
fn danger(label: &str, msg: Msg) -> Ui<'static> {
    control(label, msg, PANEL, RED)
}
fn tab(label: &str, msg: Msg, selected: bool) -> Ui<'static> {
    if selected {
        control(label, msg, SELECTED, ACCENT)
    } else {
        control(label, msg, Color::TRANSPARENT, MUTED)
    }
}
fn badge(label: impl Into<String>, color: Color) -> Ui<'static> {
    container(text(label.into()).size(12).style(move |theme| text::Style {
        color: Some(tint(theme, color)),
    }))
    .padding([3, 7])
    .style(move |theme| {
        surface(
            Color {
                a: 0.10,
                ..tint(theme, color)
            },
            5.,
        )
    })
    .into()
}
fn title(s: impl Into<String>, size: u16) -> Ui<'static> {
    text(s.into())
        .size(f32::from(size))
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
fn field_style(theme: &Theme, state: text_input::Status) -> text_input::Style {
    text_input::Style {
        background: if state == text_input::Status::Hovered {
            RAISED
        } else {
            BG
        }
        .into(),
        border: Border {
            width: 1.,
            radius: 7.into(),
            color: if matches!(state, text_input::Status::Focused { .. }) {
                theme.palette().primary
            } else {
                LINE
            },
        },
        icon: MUTED,
        placeholder: MUTED,
        value: TEXT,
        selection: LINE,
    }
}

fn field<'a>(hint: &str, s: &str, f: fn(String) -> Msg) -> Ui<'a> {
    text_input(hint, s)
        .style(field_style)
        .on_input(f)
        .padding(10)
        .size(15)
        .into()
}
#[derive(Clone, Eq, PartialEq)]
struct Choice<T>(T, String);
impl<T> Display for Choice<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
fn gate_editor(lang: UiLanguage, g: &gates::Editor) -> Ui<'static> {
    use gates::{Input, Kind};
    use GateApprovalPolicy::{AllowInProject, AskInInbox};
    let choices = [
        Kind::Off,
        Kind::Json,
        Kind::Sections,
        Kind::Contains,
        Kind::Command,
    ]
    .into_iter()
    .map(|k| Choice(k, lang.tr(k.name()).into()))
    .collect();
    let mut fields = column![
        section(lang.tr("Verification gate")),
        pick(choices, Some(g.kind), "", |k| Msg::Gate(Input::Mode(k)))
    ]
    .spacing(8);
    if g.kind != Kind::Off {
        fields = fields.push(
            row![
                note(lang.tr("Max retries")),
                horizontal_space(),
                row((0..=2).map(|n| tab(
                    &n.to_string(),
                    Msg::Gate(Input::Retries(n)),
                    g.retries == n
                )))
                .spacing(6)
            ]
            .align_y(Center),
        );
    }
    match g.kind {
        Kind::Sections | Kind::Contains => {
            fields = fields.push(field(
                lang.tr("Markers separated by commas"),
                &g.markers,
                |s| Msg::Gate(Input::Markers(s)),
            ))
        }
        Kind::Command => {
            fields = fields
                .push(field(lang.tr("Executable"), &g.program, |s| {
                    Msg::Gate(Input::Program(s))
                }))
                .push(field(
                    lang.tr("Arguments · comma-separated or JSON array"),
                    &g.args,
                    |s| Msg::Gate(Input::Args(s)),
                ))
                .push(field(
                    lang.tr("Absolute working directory"),
                    &g.directory,
                    |s| Msg::Gate(Input::Directory(s)),
                ))
                .push(pick(
                    vec![
                        Choice(AskInInbox, lang.tr("Ask in Inbox").into()),
                        Choice(AllowInProject, lang.tr("Allow in project").into()),
                    ],
                    Some(g.approval),
                    "",
                    |p| Msg::Gate(Input::Approval(p)),
                ));
            if g.approval == AllowInProject {
                fields = fields.push(
                    text(
                        lang.tr("Runs local code without confirmation. Use trusted projects only."),
                    )
                    .color(AMBER)
                    .size(13),
                );
            }
        }
        _ => {}
    }
    fields.into()
}

fn policy_pick(
    lang: UiLanguage,
    current: FanInPolicy,
    change: impl Fn(FanInPolicy) -> Msg + 'static,
) -> Ui<'static> {
    pick(
        vec![
            Choice(FanInPolicy::Immediate, lang.tr("Immediate").into()),
            Choice(
                FanInPolicy::WaitForAllUpstream,
                lang.tr("Wait for all upstream (Synthesizer)").into(),
            ),
        ],
        Some(current),
        lang.tr("Fan-in mode"),
        change,
    )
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
        .menu_style(menu_style)
        .style(|theme: &Theme, status| pick_list::Style {
            background: if matches!(status, pick_list::Status::Active) {
                PANEL
            } else {
                RAISED
            }
            .into(),
            text_color: TEXT,
            placeholder_color: MUTED,
            handle_color: MUTED,
            border: Border {
                color: if matches!(status, pick_list::Status::Active) {
                    LINE
                } else {
                    theme.palette().primary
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

fn mark(size: u16) -> Ui<'static> {
    rail::vector(crate::icons::mark(), None, size)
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
        let lang = self.language();
        let data = &self.feed.data;
        let mut layout = column![].width(Fill);
        if self.form.is_none() {
            if let Some((msg, err)) = &self.notice {
                layout = layout.push(
                    container(
                        row![
                            text(lang.notice(msg))
                                .size(14)
                                .style(move |theme: &Theme| text::Style {
                                    color: Some(if *err { RED } else { theme.palette().primary })
                                })
                                .width(Fill),
                            soft(lang.tr("Retry sync"), Msg::Retry),
                            link(lang.tr("Dismiss"), Msg::CloseNotice)
                        ]
                        .align_y(Center),
                    )
                    .padding([4, 16])
                    .style(|_| surface(RAISED, 0.)),
                );
            }
        }
        let body = if self.engine.is_none() {
            container(note(lang.tr("Opening local database…")))
                .center(Fill)
                .into()
        } else {
            match self.tab {
                Tab::Logs => self.logs_view(),
                Tab::Settings => self.settings_view(),
                Tab::Inbox => self.inbox(data),
                Tab::Plugins => self.plugins_view(),
                Tab::Knowledge => self.knowledge_view(),
                Tab::Graph => self.graph_view(),
                Tab::Chats => {
                    let mut panes = row![].spacing(1).height(Fill);
                    let inspected = self
                        .inspector
                        .filter(|(id, _)| data.history.contains_key(id));
                    if inspected.is_none() || data.selection.split.is_none() {
                        panes = panes.push(self.sidebar(data));
                    }
                    panes = panes.push(self.conversations(data));
                    if let Some((id, tab)) = inspected {
                        panes = panes.push(self.inspector_view(data, id, tab));
                    }
                    panes.into()
                }
            }
        };
        let base = row![self.navigation(), layout.push(body).height(Fill)].height(Fill);
        if let Some(p) = &self.artifact {
            return preview::overlay(lang, p, base, self.exporting);
        }
        if let Some(menu) = &self.palette {
            return commands::overlay(lang, menu, base);
        }
        if let Some((id, anchor)) = self.agent_menu {
            if let Some(agent) = data.agent(id) {
                return self.agent_popup(agent, anchor, base);
            }
        }
        if let Some(source) = self.limits.panel {
            return limits::popup(lang, &self.limits, source, base);
        }
        if let Some(viewer) = &self.viewer {
            return stack![
                backdrop::behind_menu(base),
                opaque(image_viewer(lang, viewer))
            ]
            .into();
        }
        if let Some(f) = &self.form {
            if let Dialog::Organize(_, anchor) | Dialog::GroupOptions(_, anchor) = f.dialog {
                let dismiss =
                    iced::widget::mouse_area(iced::widget::Space::new().width(Fill).height(Fill))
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
        let lang = self.language();
        use import::{Input::*, Phase, PAGE};
        use storage::history::Source;
        let agent = self.feed.data.name(lang, p.agent);
        let mut body = column![
            row![
                title(localized!(lang, "Import {} chats", "Імпорт чатів із {}", p.source.label()), 22),
                horizontal_space(),
                badge(localized!(lang, "Into {}", "До агента {}", short(agent, 30)), ACCENT)
            ].align_y(Center),
            note(lang.tr("Only selected text conversations are copied locally. The originals stay unchanged.")),
        ].spacing(15);
        if let Some(err) = &p.error {
            body = body.push(text(lang.notice(err)).size(14).color(RED));
        }
        let mut controls = row![].spacing(8).align_y(Center);
        if !matches!(p.phase, Phase::Saving) {
            controls = controls.push(soft(lang.tr("Cancel"), Msg::Import(Close)));
        }
        controls = controls.push(horizontal_space());
        match &p.phase {
            Phase::Start => {
                let (hint,file)=match p.source{
                    Source::ChatGpt=>(lang.tr("In ChatGPT, open Settings → Data Controls → Export Data. Choose the ZIP or conversations JSON files from the export."),lang.tr("Choose ZIP or JSON")),
                    Source::Claude=>(lang.tr("In Claude Desktop, open Settings → Privacy → Export data. Choose the ZIP or conversations JSON files from the export."),lang.tr("Choose ZIP or JSON")),
                    Source::Antigravity=>(lang.tr("Read saved App, IDE and CLI chats on this device. Close active sessions first to include their latest messages. You can also pick individual conversation databases."),lang.tr("Choose .db files")),
                };
                body = body.push(text(hint).size(16).width(Fill));
                if p.source == Source::Antigravity {
                    controls = controls
                        .push(soft(file, Msg::Import(Files)))
                        .push(action(lang.tr("Find local chats"), Msg::Import(Local)));
                } else {
                    controls = controls.push(action(file, Msg::Import(Files)));
                }
            }
            Phase::Reading => body = body.push(note(lang.tr("Reading local history…"))),
            Phase::Saving => body = body.push(note(lang.tr("Saving selected conversations…"))),
            Phase::Choose(list) => {
                let total = p.matches.len();
                let mut search = row![
                    field(lang.tr("Search titles…"), &p.filter, |s| Msg::Import(
                        Search(s)
                    )),
                    note(localized!(lang, "{total} matches", "Знайдено {total}"))
                ]
                .spacing(10)
                .align_y(Center);
                if list.skipped > 0 {
                    search = search.push(note(localized!(
                        lang,
                        "{} skipped",
                        "Пропущено {}",
                        list.skipped
                    )));
                }
                if p.page > 0 {
                    search = search.push(soft(lang.tr("Previous"), Msg::Import(Page(p.page - 1))));
                }
                if (p.page + 1) * PAGE < total {
                    search = search.push(soft(lang.tr("Next"), Msg::Import(Page(p.page + 1))));
                }
                let mut choices = column![].spacing(4);
                for &i in p.matches.iter().skip(p.page * PAGE).take(PAGE) {
                    let c = &list.chats[i];
                    let selected = p.selected.contains(&i);
                    let color = if p.preview == Some(i) { SELECTED } else { BG };
                    let label = column![
                        text(short(&c.title, 40)).size(15),
                        note(localized!(
                            lang,
                            "{}  ·  {} messages  {}",
                            "{}  ·  Повідомлень: {}  {}",
                            c.origin,
                            c.entries.len(),
                            c.date().unwrap_or_default()
                        ))
                    ]
                    .spacing(3)
                    .width(Fill);
                    choices = choices.push(
                        row![
                            iced::widget::checkbox(selected)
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
                        preview = preview.push(note(lang.tr("Last 6 messages")));
                    }
                    for m in chat
                        .entries
                        .iter()
                        .skip(chat.entries.len().saturating_sub(6))
                    {
                        let who = if m.role == MessageRole::User {
                            lang.tr("You")
                        } else {
                            lang.tr("Assistant")
                        };
                        preview = preview.push(badge(who, ACCENT)).push(
                            text(short(&m.text, 800))
                                .size(14)
                                .shaping(iced::widget::text::Shaping::Advanced),
                        );
                    }
                    controls = controls.push(soft(
                        if p.selected.contains(&idx) {
                            lang.tr("Deselect")
                        } else {
                            lang.tr("Select chat")
                        },
                        Msg::Import(Toggle(idx)),
                    ));
                } else {
                    preview = preview.push(note(lang.tr("No matching conversations.")));
                }
                body = body.push(search).push(
                    row![
                        scrollable(choices.width(Fill).padding([0, 12]))
                            .width(Fill)
                            .height(Fill),
                        container(scrollable(preview.width(Fill).padding(12)))
                            .style(|theme: &Theme| surface(theme.palette().background, 10.))
                            .width(Fill)
                            .height(Fill)
                    ]
                    .spacing(10)
                    .height(320),
                );
                let n = p.selected.len();
                controls = controls.push(note(localized!(lang, "{n} selected", "Вибрано {n}")));
                if n > 0 {
                    controls = controls.push(action(lang.tr("Import selected"), Msg::Import(Save)));
                }
                body=body.push(note(lang.tr("Sending shares up to 128 KiB of recent imported text with this agent. Files and tool calls are excluded.")));
            }
        }
        container(body.push(controls.width(Fill)))
            .width(870)
            .padding(22)
            .style(|_| panel(PANEL))
            .into()
    }

    fn project_menu(&self, key: &ChatGroup) -> Ui<'static> {
        let lang = self.language();
        let Some(group) = self.feed.data.groups.iter().find(|g| &g.key == key) else {
            return soft(lang.tr("Close"), Msg::Close);
        };
        let (pin, to) = if group.pinned {
            (lang.tr("Unpin"), Placement::Projects)
        } else {
            (lang.tr("Pin project"), Placement::Pinned)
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
                container(title(
                    short(
                        if group.key == ChatGroup::Ungrouped {
                            lang.tr("Other chats")
                        } else {
                            &group.name
                        },
                        22
                    ),
                    15
                ))
                .padding([4, 9]),
                iced::widget::rule::horizontal(8),
                item(pin, Msg::MoveGroup(key.clone(), to)),
                item(
                    lang.tr("Rename"),
                    Msg::Open(Dialog::RenameGroup(key.clone()))
                ),
                match key {
                    ChatGroup::Project(id) => Some(
                        button(text(lang.tr("Delete project")).size(14))
                            .padding([7, 9])
                            .style(|_, s| btn(Color::TRANSPARENT, RED, s))
                            .on_press(Msg::Open(Dialog::Remove(Entity::Workspace(*id))))
                            .width(Fill)
                    ),
                    _ => None,
                }
            ]
            .spacing(2),
        )
        .padding(8)
        .width(220)
        .style(|_| panel(PANEL))
        .into()
    }

    fn chat_menu<'a>(&'a self, f: &'a Form, id: ChatId) -> Ui<'a> {
        let lang = self.language();
        let d = &self.feed.data;
        let (Some(chat), Some(pref)) = (d.chat(id), d.prefs.get(&id)) else {
            return soft(lang.tr("Close"), Msg::Close);
        };
        let item = |label: &str, color: Color, msg: Msg| {
            button(text(label.to_owned()).size(14))
                .style(move |_, s| btn(Color::TRANSPARENT, color, s))
                .padding([7, 9])
                .width(Fill)
                .on_press(msg)
        };
        let mut groups = vec![
            Choice(ChatGroup::Automatic, lang.tr("Automatic").into()),
            Choice(ChatGroup::Ungrouped, lang.tr("Other chats").into()),
        ];
        groups.extend(d.graph.workspaces.iter().map(|w| {
            Choice(
                ChatGroup::Project(w.id),
                localized!(lang, "Project · {}", "Проєкт · {}", short(&w.name, 20)),
            )
        }));
        groups.extend(
            d.groups
                .iter()
                .filter(|g| matches!(g.key, ChatGroup::Folder(_)))
                .map(|g| {
                    Choice(
                        g.key.clone(),
                        localized!(lang, "Folder · {}", "Папка · {}", short(&g.name, 20)),
                    )
                }),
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
            lang.tr("+ New folder").into(),
        ));

        let mut menu = column![
            container(title(short(&chat.title, 27), 15)).padding([3, 9]),
            container(note(short(
                &format!(
                    "{} · {}",
                    d.name(lang, chat.agent_id),
                    pref.model
                        .as_ref()
                        .map_or(lang.tr("Default model"), |m| &m.0)
                ),
                30
            )))
            .padding([0, 9]),
            iced::widget::rule::horizontal(9),
            item(
                if pref.pinned {
                    lang.tr("Unpin")
                } else {
                    lang.tr("Pin chat")
                },
                TEXT,
                Msg::Pin(id, !pref.pinned)
            ),
            item(lang.tr("Rename"), TEXT, Msg::Open(Dialog::Chat(Some(id)))),
            container(section(lang.tr("Group in sidebar"))).padding([4, 9]),
            pick(
                groups,
                Some(current),
                lang.tr("Choose group"),
                Msg::ChooseGroup
            )
        ]
        .spacing(2);
        if matches!(&f.group, ChatGroup::Folder(name) if name.is_empty()) {
            menu = menu.push(
                row![
                    text_input(lang.tr("Folder name"), &f.name)
                        .style(field_style)
                        .on_input(Msg::Name)
                        .on_submit(Msg::Save)
                        .size(14)
                        .padding(8),
                    action(lang.tr("Save"), Msg::Save)
                ]
                .spacing(5),
            );
        }
        if let Some((error, true)) = &self.notice {
            menu = menu.push(text(lang.notice(error)).color(RED).size(13));
        }
        menu = menu.push(iced::widget::rule::horizontal(8));
        if self.draft_preview(id).is_some() {
            menu = menu.push(item(
                lang.tr("Delete draft"),
                AMBER,
                Msg::Open(Dialog::DiscardDraft(id)),
            ));
        }
        menu = menu.push(item(
            lang.tr("Delete chat"),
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
        let lang = self.language();
        let (name, submit) = match f.dialog {
            Dialog::Organize(id, _) => return self.chat_menu(f, id),
            Dialog::GroupOptions(ref key, _) => return self.project_menu(key),
            Dialog::RenameGroup(ChatGroup::Folder(_)) => {
                (lang.tr("Rename folder"), lang.tr("Rename"))
            }
            Dialog::RenameGroup(_) => (lang.tr("Rename project"), lang.tr("Rename")),
            Dialog::Project => (lang.tr("New project"), lang.tr("Create project")),
            Dialog::Agent(None) => (lang.tr("New agent"), lang.tr("Create agent")),
            Dialog::Agent(Some(_)) => (lang.tr("Edit agent"), lang.tr("Save changes")),
            Dialog::Chat(None) => (lang.tr("New chat"), lang.tr("Create chat")),
            Dialog::Chat(Some(_)) => (lang.tr("Rename chat"), lang.tr("Rename")),
            Dialog::DiscardDraft(_) => (lang.tr("Delete draft?"), lang.tr("Delete draft")),
            Dialog::DiscardDrafts(drafts::Scope::Selected, _) => (
                lang.tr("Delete selected drafts?"),
                lang.tr("Delete selected"),
            ),
            Dialog::DiscardDrafts(drafts::Scope::All, _) => {
                (lang.tr("Clear all drafts?"), lang.tr("Clear all"))
            }
            Dialog::RemoveApi(_) => (lang.tr("Delete API profile?"), lang.tr("Delete")),
            Dialog::Remove(_) => (lang.tr("Confirm deletion"), lang.tr("Delete")),
        };
        let mut fields = column![title(name, 23)].spacing(12);
        let discarding = matches!(
            f.dialog,
            Dialog::DiscardDraft(_) | Dialog::DiscardDrafts(..)
        );
        let remove = discarding || matches!(f.dialog, Dialog::Remove(_) | Dialog::RemoveApi(_));
        if let Dialog::DiscardDrafts(scope, ref ids) = f.dialog {
            let scope_note = match scope {
                drafts::Scope::All => {
                    lang.tr("This clears drafts in all projects, including chats outside the search results.")
                }
                drafts::Scope::Selected => lang.tr("This clears drafts only in the selected chats."),
            };
            fields = fields.push(text(scope_note)).push(note(localized!(
                lang,
                "Chats to clear · {}",
                "Чатів для очищення — {}",
                ids.len()
            )));
            let mut chats = column![].spacing(6);
            for &id in ids.iter() {
                if let Some(chat) = self.feed.data.chat(id) {
                    chats = chats.push(
                        row![
                            text(short(&chat.title, 32)).size(14).width(Fill),
                            text(short(self.feed.data.name(lang, chat.agent_id), 18))
                                .size(13)
                                .color(MUTED),
                        ]
                        .spacing(8)
                        .align_y(Center),
                    );
                }
            }
            fields = fields.push(container(chats).padding(12).width(Fill).style(|_| surface(SIDE, 8.)))
                .push(text(lang.tr("Draft text and unsent attachments will be permanently deleted. Chat history will be kept.")).size(14));
        } else if let Dialog::DiscardDraft(id) = f.dialog {
            let chat = self.feed.data.chat(id).map_or("", |c| c.title.as_str());
            fields = fields.push(text(localized!(lang, "Draft text and unsent attachments in “{}” will be deleted. Chat history will be kept.", "З чату «{}» буде видалено текст чернетки й ненадіслані вкладення. Історія розмови збережеться.",
                short(chat, 64)
            )));
        } else if let Dialog::RemoveApi(id) = f.dialog {
            let name = self
                .api
                .profiles
                .iter()
                .find(|p| p.config.id == id)
                .map_or("", |p| p.config.name.as_str());
            let key = id.secret_key();
            let linked = self.feed.data.graph.nodes.iter()
                .filter(|n| matches!(&n.agent.auth_mode, AuthMode::ApiKey{secret_key_name} if *secret_key_name == key)).count();
            fields = fields.push(text(localized!(lang, "Delete “{name}”, its saved key and cached models?",
                "Видалити «{name}», збережений ключ та кеш моделей?")))
                .push(note(localized!(lang, "Linked agents: {linked}. Their chats will stay. Choose another profile to send new messages.",
                    "Пов’язаних агентів: {linked}. Чати збережуться. Для нових повідомлень виберіть інший профіль.")));
        } else if let Dialog::Remove(entity) = f.dialog {
            fields = fields.push(text(self.feed.data.deletion_warning(lang, entity)));
        } else {
            fields = fields.push(
                text_input(lang.tr("Name"), &f.name)
                    .style(field_style)
                    .padding(11)
                    .on_input(Msg::Name)
                    .on_submit(Msg::Save),
            );
        }
        if matches!(f.dialog, Dialog::Agent(_)) {
            fields = fields.push(gate_editor(lang, &f.gate));
            let api = f.channel == AuthChannel::ApiKey;
            fields = fields.push(
                row![
                    tab(
                        lang.tr("Subscription / Desktop"),
                        Msg::Provider(f.provider),
                        !api
                    ),
                    tab(lang.tr("API Key"), Msg::Api(api::Input::Channel), api)
                ]
                .spacing(6),
            );
            if api {
                fields = fields.push(self.api_agent(f))
            } else {
                fields = fields.push(section(lang.tr("Provider"))).push(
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
                        .push(section(lang.tr("Local bridge URL")))
                        .push(field(lang.tr("Local endpoint"), &f.endpoint, Msg::Endpoint))
                        .push(note(
                            lang.tr("Leave blank to use AGENT_MESH_ANTIGRAVITY_URL."),
                        ));
                } else if !matches!(f.channel, AuthChannel::Subscription | AuthChannel::OAuth) {
                    fields = fields.push(note(
                    lang.tr("Existing connection retained. Choose the provider again to use its default sign-in."),
                ));
                }
            }
            fields = fields
                .push(section(lang.tr("Fan-in mode")))
                .push(policy_pick(lang, f.policy, Msg::Policy));
            fields = fields.push(section(lang.tr("System prompt"))).push(
                text_editor(&f.system)
                    .height(110)
                    .size(15)
                    .on_action(Msg::System),
            );
        }
        let controls = row![
            horizontal_space(),
            soft(lang.tr("Cancel"), Msg::Close),
            if self.saving {
                note(lang.tr("Saving…"))
            } else if remove {
                danger(submit, Msg::Save)
            } else {
                action(submit, Msg::Save)
            }
        ]
        .spacing(10)
        .align_y(Center);
        let notice = self
            .notice
            .as_ref()
            .map(|(n, _)| text(lang.notice(n)).color(RED).size(14));
        if matches!(f.dialog, Dialog::Agent(_)) {
            let footer = column![notice, controls].spacing(8);
            return container(column![
                scrollable(container(fields).padding(24)).height(Fill),
                container(footer)
                    .padding([14, 24])
                    .width(Fill)
                    .style(|_| surface(SIDE, 10.))
            ])
            .width(505)
            .height(640)
            .style(|_| panel(PANEL))
            .into();
        }
        fields = fields.push(notice).push(controls);
        container(scrollable(container(fields).padding(24)))
            .width(505)
            .max_height(640)
            .style(|_| panel(PANEL))
            .into()
    }

    fn conversations<'a>(&'a self, d: &'a Data) -> Ui<'a> {
        let lang = self.language();
        let s = d.selection;
        if s.project.is_none() {
            return empty(
                lang.tr("Start your first project"),
                lang.tr("Group agents, keep separate chats and connect their replies."),
                action(lang.tr("+  Create project"), Msg::Open(Dialog::Project)),
            );
        }
        let Some(agent) = s.agent else {
            return empty(
                lang.tr("Add an agent"),
                lang.tr("Connect Antigravity, ChatGPT or Claude Desktop."),
                action(lang.tr("+  New agent"), Msg::Open(Dialog::Agent(None))),
            );
        };
        let mut contents = column![].width(Fill).height(Fill);
        if !d.graph.pending_approvals.is_empty()
            && !matches!(self.inspector, Some((_, InspectorTab::Lineage)))
        {
            contents = contents.push(
                container(scrollable(self.approvals(d)))
                    .max_height(118)
                    .padding(6),
            );
        }
        let mut panes = row![self.pane(d, agent, s.chat)].height(Fill);
        if let Some(c) = s.split.and_then(|id| d.chat(id)) {
            panes = panes.push(iced::widget::rule::vertical(1)).push(self.pane(
                d,
                c.agent_id,
                Some(c.id),
            ));
        }
        container(contents.push(panes))
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn pane<'a>(&'a self, d: &'a Data, agent: AgentId, chat: Option<ChatId>) -> Ui<'a> {
        let lang = self.language();
        let Some(a) = d.agent(agent) else {
            return note(lang.tr("Agent unavailable"));
        };
        let mut models = if matches!(
            a.auth_mode.channel(),
            AuthChannel::ApiKey | AuthChannel::OAuth
        ) {
            Vec::new()
        } else {
            vec![Choice(None, lang.tr("Default model").into())]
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
        let split = d.selection.split.is_some();
        let mut layout = column![
            self.chat_header(d, a, chat),
            iced::widget::rule::horizontal(1)
        ];
        if let Some(banner) = self.login_banner(a, split) {
            layout = layout.push(banner);
        }
        if let Some(id) = chat {
            let mut feed = column![].spacing(19);
            if let Some(history) = d.history.get(&id) {
                if history.is_empty() {
                    feed = feed.push(note(lang.tr("Send a message to start this conversation.")));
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
                        localized!(
                            lang,
                            "Show earlier messages · {start} remaining",
                            "Показати попередні повідомлення · Залишилося {start}"
                        ),
                        Msg::Earlier(id),
                    ));
                }
                for m in &history[start..] {
                    let user = m.role == MessageRole::User;
                    let mut body = column![]
                        .width(Fill)
                        .spacing(7)
                        .align_x(iced::Alignment::End);
                    if let Some(done) = self.feed.completed.get(&m.id) {
                        let seconds = done.elapsed.as_secs_f32();
                        let toggle = button(
                            row![
                                icon(
                                    if done.expanded {
                                        Icon::Down
                                    } else {
                                        Icon::Right
                                    },
                                    MUTED
                                ),
                                text(localized!(
                                    lang,
                                    "Completed in {seconds:.1}s · {} steps",
                                    "Завершено за {seconds:.1} с · Кроків: {}",
                                    done.stages.len() + done.tools.len()
                                ))
                                .size(13)
                            ]
                            .align_y(Center)
                            .spacing(4),
                        )
                        .padding([4, 2])
                        .style(|_, st| btn(Color::TRANSPARENT, MUTED, st))
                        .on_press(Msg::ToggleSteps(m.id));
                        body = body.push(container(toggle).width(Fill));
                        if done.expanded {
                            let stages =
                                column(done.stages.iter().enumerate().map(|(i, stage)| {
                                    note(format!("{}   {}", i + 1, stage_name(lang, *stage)))
                                }))
                                .spacing(5);
                            body = body.push(
                                container(stages.extend(extensions::steps(lang, &done.tools)))
                                    .padding(12)
                                    .width(Fill)
                                    .style(|_| panel(PANEL)),
                            );
                        }
                    }
                    if let Some(cards) = d.attachments.get(&m.id) {
                        body = body.push(
                            iced::widget::Row::with_children(cards.iter().enumerate().map(
                                |(i, card)| file_card(lang, card, viewer::Target::Sent(m.id, i)),
                            ))
                            .spacing(6)
                            .wrap(),
                        );
                    }
                    if !m.content.is_empty() {
                        body = body.push(message_body(
                            self.feed.body(lang, m),
                            user,
                            d.selection.split.is_some(),
                        ));
                    }
                    if let Some(usage) = d.api_usage.get(&m.id) {
                        body = body.push(container(usage::receipt(lang, *usage)).width(Fill));
                    }
                    let links = d.links.get(&m.id).map(Vec::as_slice).unwrap_or_default();
                    let mut badges = row![].spacing(5);

                    let mut delivered = HashSet::new();
                    for l in links {
                        let (who, where_to, prefix) = if l.source == m.id {
                            delivered.insert(l.edge);
                            (l.target_agent, l.target_chat, lang.tr("→ Sent to"))
                        } else {
                            (l.source_agent, l.source_chat, lang.tr("← From"))
                        };
                        let selection = Selection {
                            project: d.agent(who).map(|ag| ag.workspace_id),
                            agent: Some(who),
                            chat: Some(where_to),
                            split: None,
                        };
                        badges = badges.push(message_action(
                            format!("{prefix} {}", short(d.name(lang, who), 22)),
                            Msg::Select(selection),
                        ));
                    }
                    if links.is_empty() && matches!(m.origin, MessageOrigin::Forwarded { .. }) {
                        badges = badges.push(note(lang.tr("← Source removed")));
                    }
                    if m.role == MessageRole::Assistant {
                        if !m.content.trim().is_empty() {
                            badges = badges
                                .push(message_action(
                                    lang.tr("Pin decision").into(),
                                    Msg::Memory(memory::Input::New(id, Some(m.id))),
                                ))
                                .push(message_action(
                                    lang.tr("Save to KB").into(),
                                    Msg::Kb(kb::Input::FromChat(m.id)),
                                ));
                        }
                        for e in &outgoing {
                            if !delivered.contains(&e.id) {
                                badges = badges.push(message_action(
                                    localized!(
                                        lang,
                                        "Forward → {}",
                                        "Передати → {}",
                                        short(d.name(lang, e.target_agent_id), 16)
                                    ),
                                    Msg::Run(Action::Forward(
                                        m.id,
                                        e.id,
                                        d.visible_target(e.target_agent_id),
                                    )),
                                ));
                            }
                        }
                    }
                    let side = if user {
                        iced::Alignment::End
                    } else {
                        iced::Alignment::Start
                    };
                    if !m.content.is_empty() {
                        badges = badges.push(rail::tip(
                            button(icon(Icon::Copy, MUTED))
                                .padding(4)
                                .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                                .on_press(Msg::Copy(Arc::clone(m)))
                                .into(),
                            lang.tr("Copy"),
                        ));
                    }
                    badges = badges
                        .push(message_action(
                            lang.tr("Fork").into(),
                            Msg::Run(Action::Fork(id, m.id, actions::ForkMode::Open)),
                        ))
                        .push(rail::tip(
                            button(icon(Icon::Split, MUTED))
                                .padding(4)
                                .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                                .on_press(Msg::Run(Action::Fork(
                                    id,
                                    m.id,
                                    actions::ForkMode::Split,
                                )))
                                .into(),
                            lang.tr("Fork in Split View"),
                        ));
                    let footer = container(badges.align_y(Center).wrap())
                        .width(Fill)
                        .align_x(side);
                    feed = feed.push(column![body, footer].spacing(4).width(Fill));
                }
            }
            for draft in self.feed.drafts.values().filter(|d| d.chat == id) {
                let mut reply = column![].width(Fill).spacing(14);
                reply = reply.extend(extensions::steps(lang, &draft.tools));
                if !draft.visible().is_empty() {
                    reply = reply.push(draft.body(lang));
                }
                reply = reply.push(text(activity(lang, draft)).size(14).color(MUTED));
                feed = feed.push(reply);
            }
            let Some(input) = self.feed.editors.get(&id) else {
                return note(lang.tr("Opening chat…"));
            };
            let shortcut = self.settings.values.send_shortcut;
            let composer = container(
                text_editor(input)
                    .placeholder(lang.tr("Write a message…"))
                    .size(15)
                    .line_height(text::LineHeight::Absolute(22.into()))
                    .wrapping(text::Wrapping::WordOrGlyph)
                    .height(iced::Length::Shrink)
                    .padding([0, 5])
                    .key_binding(move |key| composer::binding(id, shortcut, key))
                    .on_action(move |edit| Msg::Edit(id, edit))
                    .style(|_, _| text_editor::Style {
                        background: Color::TRANSPARENT.into(),
                        border: Border::default(),
                        placeholder: MUTED,
                        value: TEXT,
                        selection: LINE,
                    }),
            )
            .id(composer::editor_id(id))
            .max_height(7 * 22)
            .width(Fill);
            let saving = self.nav.saving_models.contains(&id);
            let model = if saving {
                note(lang.tr("Saving model…"))
            } else if d.active(id) {
                note(short(
                    selected_model.map_or(lang.tr("Default model"), |m| &m.0),
                    20,
                ))
            } else {
                model::picker(lang, id, models, selected_model)
            };
            let sending = self.busy_composers.contains(&id);
            let draft = self.attachments.drafts.get(&id);
            let loading = draft.is_some_and(|d| d.loading > 0);
            let has_files = draft.is_some_and(|d| !d.files.is_empty());
            let send = if d.active(id) {
                button(icon(Icon::Stop, BG)).on_press(Msg::Run(Action::Cancel(id)))
            } else {
                button(icon(Icon::Send, BG)).on_press_maybe(
                    (!saving
                        && !self.autosave.conflicts.contains_key(&id)
                        && !sending
                        && !loading
                        && (has_files || input.lines().any(|line| !line.text.trim().is_empty())))
                    .then_some(Msg::Send(id)),
                )
            }
            .padding(8)
            .style(|theme, st| button::Style {
                background: Some(
                    match st {
                        button::Status::Hovered => theme.palette().primary,
                        button::Status::Disabled => MUTED,
                        _ => TEXT,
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
                lang.tr("Attach files or images"),
                Msg::Attach(attachments::Input::Begin(
                    Some(id),
                    attachments::Source::Picker,
                )),
            );
            let mut buttons = row![
                menu,
                container(model).max_width(if split {
                    112
                } else if self.inspector.is_some() {
                    155
                } else {
                    218
                }),
                self.plugin_pill(agent, selected_model),
                self.token_meter(id, input, split || self.inspector.is_some()),
                horizontal_space()
            ]
            .align_y(Center)
            .spacing(6);
            if !split && self.inspector.is_none() {
                buttons = buttons
                    .push(
                        text(match shortcut {
                            SendShortcut::Enter => lang.tr("Shift+Enter for a new line"),
                            SendShortcut::CtrlEnter => lang.tr("Ctrl+Enter to send"),
                        })
                        .size(12)
                        .color(MUTED),
                    )
                    .push(iced::widget::Space::new().width(4));
            }
            let send = rail::tip(
                send.into(),
                if d.active(id) {
                    lang.tr("Stop")
                } else {
                    lang.tr("Send")
                },
            );
            let controls = column![composer, buttons.push(send)].spacing(10);
            let drop_here = self.attachments.dragging && self.attachment_target() == Some(id);
            let mut strip = column![].spacing(4);
            if self.autosave.conflicts.contains_key(&id) {
                strip = strip
                    .push(
                        text(lang.tr("Draft changed on another device."))
                            .size(14)
                            .color(AMBER),
                    )
                    .push(
                        row![
                            soft(lang.tr("Keep mine"), Msg::KeepLocal(id)),
                            link(lang.tr("Use shared"), Msg::UseShared(id))
                        ]
                        .spacing(5),
                    );
            }
            if !sending && !d.active(id) {
                if let Some(menu) = inspector::mention_menu(lang, d, agent, id, input) {
                    strip = strip.push(menu);
                }
            }
            if let Some(draft) = draft.filter(|_| has_files) {
                let cards = iced::widget::Row::with_children(
                    draft
                        .cards
                        .iter()
                        .enumerate()
                        .map(|(i, card)| file_card(lang, card, viewer::Target::Draft(id, i))),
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
                strip = strip.push(badge(lang.tr("Drop files here to attach"), ACCENT));
            } else if loading {
                strip = strip.push(note(lang.tr("Preparing attachments…")));
            }
            let bar = container(column![strip, controls].spacing(
                if has_files || loading || drop_here {
                    8
                } else {
                    0
                },
            ))
            .width(Fill)
            .padding(iced::Padding::from([10, 12]).top(14))
            .style(move |theme| container::Style {
                border: Border {
                    color: if drop_here {
                        theme.palette().primary
                    } else {
                        LINE
                    },
                    radius: 16.into(),
                    width: 1.,
                },
                ..surface(COMPOSER, 16.)
            });
            layout = layout
                .push(selectable::feed(id, transcript::transcript(feed)))
                .push(
                    container(container(bar).max_width(780))
                        .padding(if split { 10 } else { 18 })
                        .center_x(Fill),
                );
        } else {
            layout = layout.push(empty(
                lang.tr("No chats yet"),
                lang.tr("Start an isolated conversation."),
                action(lang.tr("+  Chat"), Msg::Open(Dialog::Chat(None))),
            ));
        }
        let pane = container(layout)
            .width(Fill)
            .height(Fill)
            .style(|theme: &Theme| surface(theme.palette().background, 0.));
        if let Some(id) = chat.filter(|_| d.selection.split.is_some()) {
            iced::widget::mouse_area(pane)
                .on_enter(Msg::Attach(attachments::Input::Over(id)))
                .into()
        } else {
            pane.into()
        }
    }

    fn graph_view(&self) -> Ui<'_> {
        let lang = self.language();
        let d = &self.feed.data;
        let g = &self.graph;
        let editor = &g.editor;
        let mut toolbar = row![title(lang.tr("Agent graph"), 20)]
            .spacing(10)
            .align_y(Center);
        if let Some(ws) = d.selection.project {
            toolbar = toolbar.push(tab(
                lang.tr("Current Project"),
                Msg::Scope(GraphScope::Project(ws)),
                g.scope == GraphScope::Project(ws),
            ));
        }
        toolbar = toolbar
            .push(tab(
                lang.tr("All Projects"),
                Msg::Scope(GraphScope::AllProjects),
                g.scope == GraphScope::AllProjects,
            ))
            // During a monitor change the new scale can precede the resize.
            // Keep two lines for the hint even with wider fallback fonts.
            .push(
                container(
                    text(lang.tr("Drag to pan  ·  Scroll to zoom"))
                        .size(12)
                        .color(MUTED),
                )
                .align_right(Fill)
                .max_height(34)
                .clip(true),
            )
            .push(soft(lang.tr("Fit"), Msg::Camera(None)));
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
                        lang.tr("Selected Edge")
                    } else {
                        lang.tr("New connection")
                    },
                    18
                ),
                horizontal_space(),
                link(lang.tr("Reset"), Msg::EditEdge(None))
            ]
            .align_y(Center),
            section(lang.tr("Source agent")),
            pick(agents.clone(), editor.source, lang.tr("From"), Msg::Source),
            section(lang.tr("Target agent")),
            pick(agents, editor.target, lang.tr("To"), Msg::Target),
            section(lang.tr("Handoff format")),
            pick(
                vec![
                    Choice(HandoffFormat::FullText, lang.tr("Full text").into()),
                    Choice(
                        HandoffFormat::StructuredBrief,
                        lang.tr("Structured brief").into()
                    )
                ],
                Some(editor.format),
                lang.tr("Handoff format"),
                Msg::Format
            ),
            section(lang.tr("Delivery")),
            row![
                tab(
                    lang.tr("Manual"),
                    Msg::Mode(EdgeMode::Manual),
                    editor.mode == EdgeMode::Manual
                ),
                tab(
                    lang.tr("Approval"),
                    Msg::Mode(EdgeMode::RequireApproval),
                    editor.mode == EdgeMode::RequireApproval
                ),
                tab(
                    lang.tr("Auto"),
                    Msg::Mode(EdgeMode::Auto { max_hops: 3 }),
                    matches!(editor.mode, EdgeMode::Auto { .. })
                )
            ]
            .spacing(4),
        ]
        .spacing(10);
        if matches!(editor.mode, EdgeMode::Auto { .. }) {
            side = side.push(section(lang.tr("Max hops"))).push(field(
                "1–255",
                &editor.hops,
                Msg::Hops,
            ));
        }
        side = side
            .push(section(lang.tr("Transform template")))
            .push(field(lang.tr("Optional"), &editor.template, Msg::Template))
            .push(note(lang.tr("Use {{source_agent}} and {{content}}.")));
        let mut save = row![action(
            if editor.id.is_some() {
                lang.tr("Save changes")
            } else {
                lang.tr("Connect agents")
            },
            Msg::SaveEdge
        )]
        .spacing(8);
        if let Some(id) = editor.id {
            save = save.push(danger(
                lang.tr("Delete"),
                Msg::Open(Dialog::Remove(Entity::Edge(id))),
            ));
        }
        side = side.push(save);
        if let Some(agent) = editor
            .target
            .or(d.selection.agent)
            .and_then(|id| d.agent(id))
            .filter(|a| g.visible(Some(a.workspace_id)))
        {
            let id = agent.id;
            let kind = gates::Kind::of(agent.verification_gate.as_ref());
            let node = column![
                row![
                    title(short(&agent.name, 18), 16),
                    horizontal_space(),
                    link(lang.tr("Edit"), Msg::Open(Dialog::Agent(Some(id))))
                ]
                .align_y(Center),
                soft(
                    format!(
                        "{} · {}",
                        lang.tr("Verification gate"),
                        lang.tr(kind.name())
                    ),
                    Msg::Open(Dialog::Agent(Some(id)))
                ),
                soft(lang.tr("Re-run from node"), Msg::Run(Action::Replay(id))),
                section(lang.tr("Fan-in mode")),
                policy_pick(lang, agent.fan_in_policy, move |p| Msg::Run(
                    Action::Policy(id, p)
                ))
            ]
            .spacing(8);
            side = column![
                container(node)
                    .padding(12)
                    .width(Fill)
                    .style(|_| panel(PANEL)),
                side
            ]
            .spacing(14);
        }
        side = side
            .push(iced::widget::rule::horizontal(10))
            .push(section(lang.tr("Connections")));
        for edge in d.graph.edges.iter().filter(|e| g.visible(e.workspace_id)) {
            let (label, c) = graph::edge_label(lang, edge);
            let name = format!(
                "{} → {}",
                short(d.name(lang, edge.source_agent_id), 13),
                short(d.name(lang, edge.target_agent_id), 13)
            );
            side = side.push(
                button(column![text(name).size(14), text(label).size(12).color(c)].spacing(4))
                    .width(Fill)
                    .padding(9)
                    .style(|_, s| btn(PANEL, TEXT, s))
                    .on_press(Msg::EditEdge(Some(edge.id))),
            );
        }
        use mission::Panel;
        let activity = self.mission.panel == Panel::Activity;
        let knowledge = self.mission.panel == Panel::Knowledge;
        let count = self.mission.count(&d.graph, mission::Filter::All);
        let switch = row![
            tab(
                lang.tr("Connections"),
                Msg::GraphPanel(Panel::Connections),
                !activity && !knowledge
            ),
            tab(
                &localized!(lang, "Inbox · {count}", "Вхідні · {count}"),
                Msg::GraphPanel(Panel::Activity),
                activity
            ),
            tab("KB", Msg::GraphPanel(Panel::Knowledge), knowledge)
        ]
        .spacing(4);
        let content: Ui<'_> = if knowledge {
            self.knowledge_panel()
        } else if activity {
            self.activity_panel(d, true)
        } else {
            let mut group = column![].spacing(12);
            for w in &d.graph.fan_in_waiting {
                if d.agent(w.target_agent_id)
                    .is_some_and(|a| g.visible(Some(a.workspace_id)))
                {
                    group = group.push(self.waiting_card(d, w));
                }
            }
            scrollable(container(group.push(side)).width(Fill).padding(16))
                .height(Fill)
                .into()
        };
        let board = graph::Board::new(lang, d, g);
        let stage: Ui<'_> = if board.positions.is_empty() && board.kb_positions.is_empty() {
            empty(
                lang.tr("No agents"),
                lang.tr("Add agents in Chats to connect them here."),
                soft(lang.tr("Open Chats"), Msg::Tab(Tab::Chats)),
            )
        } else {
            surface_canvas(board, Fill)
        };
        column![
            container(toolbar).padding([12, 18]),
            row![
                container(stage).width(Fill).height(Fill).clip(true),
                container(column![
                    container(column![section(lang.tr("Mission Control")), switch].spacing(8))
                        .padding([10, 14]),
                    content
                ])
                .width(310)
                .height(Fill)
                .style(|_| surface(SIDE, 0.))
            ]
            .height(Fill)
        ]
        .into()
    }
    fn logs_view(&self) -> Ui<'_> {
        let lang = self.language();
        let mut bar = row![].spacing(8).align_y(Center);
        for file in ["info.log", "warning.log", "error.log"] {
            bar = bar.push(tab(file, Msg::Logs(file, self.limit), file == self.file));
        }
        let file = self.file;
        bar = bar
            .push(horizontal_space())
            .push(note(lang.tr("Lines")))
            .push(
                pick_list([50, 100, 250, 500, 1000], Some(self.limit), move |n| {
                    Msg::Logs(file, n)
                })
                .menu_style(menu_style)
                .text_size(14),
            )
            .push(action(lang.tr("Refresh"), Msg::Logs(self.file, self.limit)));
        let lines = if self.log_lines.is_empty() {
            lang.tr("No entries in this log.")
        } else {
            self.log_lines.as_str()
        };
        column![
            title(lang.tr("Logs"), 24),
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

// Locate a menu anchor in window space, clipped by every parent scrollable.
pub(super) fn visible_bounds(target: iced::widget::Id) -> Task<Option<iced::Rectangle>> {
    use iced::{
        advanced::widget::{
            self,
            operation::{Outcome, Scrollable},
            Id, Operation,
        },
        Rectangle, Vector,
    };
    struct Locate {
        target: Id,
        offset: Vector,
        clip: Option<Rectangle>,
        scroll: Option<(Vector, Rectangle)>,
        found: Option<Rectangle>,
    }
    impl Operation<Option<Rectangle>> for Locate {
        fn scrollable(
            &mut self,
            _: Option<&Id>,
            bounds: Rectangle,
            _: Rectangle,
            delta: Vector,
            _: &mut dyn Scrollable,
        ) {
            self.scroll = Some((delta, bounds - self.offset));
        }
        fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
            if id == Some(&self.target) {
                let area = bounds - self.offset;
                self.found = match self.clip {
                    Some(clip) => clip.intersection(&area),
                    None => Some(area),
                };
            }
        }
        fn traverse(&mut self, children: &mut dyn FnMut(&mut dyn Operation<Option<Rectangle>>)) {
            if self.found.is_some() {
                return;
            }
            let Some((delta, bounds)) = self.scroll.take() else {
                children(self);
                return;
            };
            let old = (self.offset, self.clip);
            self.clip = match self.clip {
                Some(clip) => clip.intersection(&bounds),
                None => Some(bounds),
            };
            if self.clip.is_some() {
                self.offset += delta;
                children(self);
            }
            (self.offset, self.clip) = old;
        }
        fn finish(&self) -> Outcome<Option<Rectangle>> {
            Outcome::Some(self.found)
        }
    }
    widget::operate(Locate {
        target,
        offset: Vector::ZERO,
        clip: None,
        scroll: None,
        found: None,
    })
}
