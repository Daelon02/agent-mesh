use super::drag::{Directory, Row};
use super::*;
pub(super) use crate::icons::Icon;
use iced::widget::column;
use iced::widget::svg;
use iced::widget::{tooltip, tooltip::Position};

const ON: Color = RAISED;
const DIM: Color = MUTED;
const LABEL: Color = TEXT;

pub(super) fn icon(kind: Icon, color: Color) -> Ui<'static> {
    vector(kind.asset(), Some(color), 18)
}

pub(super) fn vector(
    asset: &'static crate::icons::Asset,
    color: Option<Color>,
    size: u16,
) -> Ui<'static> {
    surface_canvas(Glyph { asset, color }, f32::from(size))
}

struct Glyph {
    asset: &'static crate::icons::Asset,
    color: Option<Color>,
}

#[derive(Default)]
struct GlyphCache(std::cell::RefCell<Option<(u64, svg::Style, iced_tiny_skia::geometry::Cache)>>);

impl canvas::Program<Msg> for Glyph {
    type State = GlyphCache;
    fn draw(
        &self,
        state: &GlyphCache,
        _: &iced::Renderer,
        theme: &Theme,
        bounds: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let style = svg::Style {
            color: self.color.map(|color| tint(theme, color)),
        };
        let mut cache = state.0.borrow_mut();
        let id = self.asset.id();
        if let Some((key, previous, geometry)) = cache.as_ref() {
            if *key == id && *previous == style && geometry.clip_bounds == bounds {
                return vec![iced_tiny_skia::Geometry::Cache(geometry.clone())];
            }
        }
        let geometry = self.asset.geometry(bounds, style);
        *cache = Some((id, style, geometry.clone()));
        vec![iced_tiny_skia::Geometry::Cache(geometry)]
    }
}

pub(super) fn tip<'a>(item: Ui<'a>, s: impl Into<String>) -> Ui<'a> {
    tooltip(item, text(s.into()).size(13), Position::FollowCursor)
        .gap(12)
        .padding(7)
        .style(|_| surface(ON, 6.))
        .into()
}
pub(super) fn icon_button(kind: Icon, label: &str, msg: Msg) -> Ui<'static> {
    tip(
        button(icon(kind, LABEL))
            .padding(6)
            .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
            .on_press(msg)
            .into(),
        label.to_owned(),
    )
}

pub(super) fn chooser_style(_: &Theme, s: pick_list::Status) -> pick_list::Style {
    pick_list::Style {
        background: if matches!(s, pick_list::Status::Active) {
            Color::TRANSPARENT
        } else {
            ON
        }
        .into(),
        text_color: TEXT,
        placeholder_color: LABEL,
        handle_color: DIM,
        border: Border {
            radius: 8.into(),
            ..Default::default()
        },
    }
}
pub(super) fn chooser<T: Clone + Eq + 'static>(
    choices: Vec<Choice<T>>,
    selected: Option<T>,
    placeholder: &'static str,
    on: impl Fn(T) -> Msg + 'static,
    size: u16,
) -> Ui<'static> {
    let value = choices
        .iter()
        .find(|item| Some(&item.0) == selected.as_ref())
        .cloned();
    pick_list(choices, value, move |c| on(c.0))
        .placeholder(placeholder)
        .menu_style(super::menu_style)
        .style(chooser_style)
        .width(Fill)
        .text_size(f32::from(size))
        .padding([7, 6])
        .into()
}
pub(super) fn more_button(label: &str, msg: Msg) -> Ui<'static> {
    // Keep the dots inside the pixel-aligned inset of the 30px menu target.
    tip(
        button(vector(Icon::More.asset(), Some(LABEL), 16))
            .padding(7)
            .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
            .on_press(msg)
            .into(),
        label,
    )
}

fn options(lang: UiLanguage, id: ChatId, slot: &'static str) -> Ui<'static> {
    let anchor = iced::widget::Id::from(format!("options-{slot}-{id}"));
    container(more_button(
        lang.tr("Chat options"),
        Msg::Options(id, anchor.clone()),
    ))
    .id(anchor)
    .width(drag::OPTIONS_WIDTH)
    .into()
}
fn chat_row(
    app: &App,
    data: &Data,
    i: usize,
    pinned: bool,
    slot: &'static str,
    draft: Option<&str>,
) -> Ui<'static> {
    let lang = app.language();
    let indent = if slot == "group" { 15 } else { 0 };
    let c = &data.chats[i];
    let selected = data.selection.chat == Some(c.id);
    let model = data.model(c.id).map_or(lang.tr("Default"), |m| &m.0);
    let agent = data.agent(c.agent_id);
    let ai = agent.map_or("", |a| agent_provider(a));
    let mut details = format!("{}  ·  {}  ·  {}", data.name(lang, c.agent_id), ai, model);
    let color = if data.active(c.id) {
        ACCENT
    } else if selected {
        TEXT
    } else {
        DIM
    };
    let mut label = row![].align_y(Center).spacing(9);
    if indent > 0 {
        label = label.push(iced::widget::Space::new().width(indent));
    }
    let line = |value: String, size: u16| {
        text(value)
            .size(f32::from(size))
            .wrapping(iced::widget::text::Wrapping::None)
            .width(Fill)
            .shaping(iced::widget::text::Shaping::Advanced)
    };
    let title = line(short(&c.title, if indent == 0 { 25 } else { 23 }), 14);
    let selecting = app.nav.filter == ChatFilter::Drafts;
    if !selecting || pinned {
        label = label.push(icon(if pinned { Icon::Pin } else { Icon::Chat }, color));
    }
    if agent.is_some_and(|a| a.auth_mode.channel() == AuthChannel::ApiKey) {
        label = label.push(badge("API", MANUAL))
    }
    label = label.push(title);
    if let Some((_, outcome)) = app.mission.unread.get(&c.id) {
        let color = match outcome {
            mission::Outcome::Completed(_) => ACCENT,
            mission::Outcome::Failed(_) => RED,
        };
        label = label.push(inbox::dot(color));
    }
    let mut body = column![label].width(Fill).spacing(3);
    if let Some(preview) = draft {
        details.push_str(&localized!(
            lang,
            "\nDraft · {preview}",
            "\nЧернетка · {preview}"
        ));
        let badge = text(lang.tr("Draft")).size(12).color(AMBER).font(Font {
            weight: iced::font::Weight::Semibold,
            ..Font::DEFAULT
        });
        let snippet = line(
            drafts::shorten(preview, if indent == 0 && !selecting { 18 } else { 15 }),
            12,
        )
        .color(DIM);
        let detail = row![badge, container(snippet).width(Fill).height(16).clip(true)]
            .padding(iced::Padding::default().left(if indent == 0 { 0 } else { indent + 9 }))
            .spacing(6)
            .align_y(Center);
        body = body.push(detail);
    }
    let open = button(body)
        .padding([7, 9])
        .width(Fill)
        .clip(true)
        .style(move |_, st| btn(Color::TRANSPARENT, if selected { TEXT } else { LABEL }, st))
        .on_press(Msg::ChooseChat(c.id));
    let id = c.id;
    let mut entry = row![].align_y(Center);
    if selecting {
        let check = iced::widget::checkbox(app.nav.checked_drafts.contains(&id))
            .size(16)
            .spacing(0)
            .on_toggle(move |value| Msg::CheckDraft(id, value));
        entry = entry.push(container(check).padding(iced::Padding::default().left(8)));
    }
    container(
        entry
            .push(tip(
                open.into(),
                format!("{}\n{}", short(&c.title, 60), details),
            ))
            .push(options(lang, id, slot)),
    )
    .width(Fill)
    .style(move |_| surface(if selected { ON } else { Color::TRANSPARENT }, 9.))
    .into()
}
fn heading(label: &str) -> Ui<'static> {
    container(text(label.to_owned()).size(13).color(DIM).font(Font {
        weight: iced::font::Weight::Semibold,
        ..Font::DEFAULT
    }))
    .padding([7, 9])
    .into()
}

fn filter_tabs(lang: UiLanguage, active: ChatFilter, count: usize) -> Ui<'static> {
    let tab = |filter, label: &'static str| {
        let selected = active == filter;
        let color = if selected { TEXT } else { MUTED };
        let mut content = row![text(label).size(13).color(color)]
            .spacing(6)
            .align_y(Center);
        if filter == ChatFilter::Drafts {
            content = content.push(text(count.to_string()).size(12).color(if count > 0 {
                AMBER
            } else {
                MUTED
            }));
        }
        button(container(content).center_x(Fill))
            .padding([5, 4])
            .height(28)
            .width(Fill)
            .style(move |_, status| {
                btn(
                    if selected { ON } else { Color::TRANSPARENT },
                    color,
                    status,
                )
            })
            .on_press(Msg::ChatFilter(filter))
    };
    row![
        tab(ChatFilter::All, lang.tr("All chats")),
        tab(ChatFilter::Drafts, lang.tr("Drafts"))
    ]
    .spacing(4)
    .into()
}

fn draft_actions(lang: UiLanguage, count: usize) -> Ui<'static> {
    let remove = button(
        container(text(localized!(lang, "Delete ({count})", "Видалити ({count})")).size(13))
            .center_x(Fill),
    )
    .width(Fill)
    .height(28)
    .padding([5, 2])
    .style(move |_, state| btn(PANEL, if count == 0 { MUTED } else { AMBER }, state))
    .on_press_maybe((count > 0).then_some(Msg::ReviewDrafts(drafts::Scope::Selected)));
    let all = button(container(text(lang.tr("Clear all")).size(13)).center_x(Fill))
        .width(Fill)
        .height(28)
        .padding([5, 2])
        .style(|_, state| btn(Color::TRANSPARENT, RED, state))
        .on_press(Msg::ReviewDrafts(drafts::Scope::All));
    row![remove, all].spacing(4).into()
}

impl App {
    pub(super) fn sidebar(&self, d: &Data) -> Ui<'_> {
        let lang = self.language();
        let s = d.selection;
        let mut names = HashMap::new();
        for n in &d.graph.nodes {
            *names
                .entry((n.agent.provider_kind, n.agent.name.as_str()))
                .or_insert(0) += 1;
        }
        let projects: HashMap<_, _> = d
            .graph
            .workspaces
            .iter()
            .map(|w| (w.id, w.name.as_str()))
            .collect();
        let choices = d
            .graph
            .nodes
            .iter()
            .map(|node| {
                let a = &node.agent;
                let ai = agent_provider(a);
                let label = if names
                    .get(&(a.provider_kind, a.name.as_str()))
                    .is_some_and(|n| *n > 1)
                {
                    let project = projects.get(&a.workspace_id).copied().unwrap_or_default();
                    if a.name.eq_ignore_ascii_case(ai) {
                        format!("{ai} · {}", short(project, 11))
                    } else {
                        format!("{ai} · {} / {}", short(&a.name, 6), short(project, 6))
                    }
                } else if a.name.eq_ignore_ascii_case(ai) {
                    ai.to_owned()
                } else {
                    format!(
                        "{ai} · {}",
                        short(&a.name, if ai.len() > 8 { 12 } else { 15 })
                    )
                };
                Choice(a.id, label)
            })
            .collect();
        let new_chat = button(
            row![icon(Icon::Plus, TEXT), title(lang.tr("New Chat"), 14)]
                .spacing(6)
                .align_y(Center),
        )
        .padding([7, 9])
        .on_press(Msg::Command(palette::Command::NewChat))
        .style(|_, st| btn(PANEL, TEXT, st));
        let commands = button(text("Ctrl+K").size(12))
            .padding([6, 11])
            .style(|_, st| button::Style {
                border: Border {
                    color: LINE,
                    width: 1.,
                    radius: 16.into(),
                },
                ..btn(Color::TRANSPARENT, MUTED, st)
            })
            .on_press(Msg::Palette(palette::Input::Toggle));
        let mut header = column![row![
            new_chat,
            horizontal_space(),
            icon_button(
                Icon::Search,
                lang.tr("Search chats · Ctrl+F"),
                Msg::FindChats
            ),
            tip(commands.into(), lang.tr("Command palette"))
        ]
        .align_y(Center)]
        .spacing(7);
        if let Some(q) = &self.nav.search {
            header = header.push(
                row![
                    text_input(lang.tr("Search chats, AI or model"), q)
                        .style(field_style)
                        .id(iced::widget::Id::new(composer::SEARCH))
                        .on_input(|s| Msg::SearchChats(Some(s)))
                        .padding(7)
                        .size(14),
                    icon_button(Icon::Close, lang.tr("Close search"), Msg::SearchChats(None))
                ]
                .align_y(Center),
            );
        }
        let mut agents = row![chooser(
            choices,
            s.agent,
            lang.tr("Choose AI"),
            Msg::ChooseAgent,
            14
        )]
        .align_y(Center);
        if let Some(id) = s.agent {
            let anchor = iced::widget::Id::new("sidebar-agent-options");
            agents = agents
                .push(
                    container(more_button(
                        lang.tr("Agent menu"),
                        Msg::AgentOptions(id, anchor.clone()),
                    ))
                    .id(anchor),
                )
                .push(icon_button(
                    Icon::Import,
                    lang.tr("Import chats"),
                    Msg::Import(import::Input::Open(id)),
                ));
        }
        let drafts = self.sidebar_drafts();
        let drafts_only = self.nav.filter == ChatFilter::Drafts;
        header = header
            .push(agents)
            .push(filter_tabs(lang, self.nav.filter, drafts.len()));
        if drafts_only && !drafts.is_empty() {
            header = header.push(draft_actions(lang, self.nav.checked_drafts.len()));
        }
        let chat_item = |i: usize, pinned, slot| {
            chat_row(
                self,
                d,
                i,
                pinned,
                slot,
                drafts.get(&d.chats[i].id).map(String::as_str),
            )
        };
        let mut list = Directory::new();
        let q = self
            .nav
            .search
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        if drafts_only || !q.is_empty() {
            if !q.is_empty() {
                list = list.push(Row::Plain, heading(lang.tr("Search results")));
            }
            let mut count = 0;
            // Use the flat directory so a pinned project chat occurs only once.
            for (i, c) in d.chats.iter().enumerate() {
                let preview = drafts.get(&c.id);
                if drafts_only && preview.is_none() {
                    continue;
                }
                let ai = d.agent(c.agent_id).map_or("", |a| agent_provider(a));
                if q.is_empty()
                    || [
                        c.title.as_str(),
                        d.name(lang, c.agent_id),
                        ai,
                        d.model(c.id).map_or("", |m| &m.0),
                        preview.map_or("", String::as_str),
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&q))
                {
                    count += 1;
                    list = list.push(Row::Plain, chat_item(i, d.prefs[&c.id].pinned, "search"));
                }
            }
            if count == 0 {
                let empty = match (drafts_only, drafts.is_empty()) {
                    (true, true) => lang.tr("No drafts"),
                    (true, false) => lang.tr("No drafts match your search"),
                    _ => lang.tr("No matching chats"),
                };
                list = list.push(Row::Plain, heading(empty));
            }
        } else {
            for pinned in [true, false] {
                if pinned {
                    if d.pinned.is_empty() && !d.groups.iter().any(|g| g.pinned) {
                        continue;
                    }
                    list = list.push(
                        Row::Pinned,
                        container(heading(lang.tr("Pinned"))).width(Fill),
                    );
                    for &i in &d.pinned {
                        list = list.push(Row::Pin(d.chats[i].id), chat_item(i, true, "pinned"));
                    }
                } else {
                    list = list.push(
                        Row::Projects,
                        row![
                            heading(lang.tr("Projects")),
                            horizontal_space(),
                            icon_button(
                                Icon::Plus,
                                lang.tr("New project"),
                                Msg::Open(Dialog::Project)
                            )
                        ]
                        .align_y(Center),
                    );
                }
                for group in d.groups.iter().filter(|g| g.pinned == pinned) {
                    let open = self
                        .nav
                        .expanded
                        .get(&group.key)
                        .copied()
                        .unwrap_or_else(|| {
                            group.rows.iter().any(|&i| Some(d.chats[i].id) == s.chat)
                        });
                    let mut label = row![
                        icon(if open { Icon::Down } else { Icon::Right }, DIM),
                        icon(Icon::Folder, if pinned || open { ACCENT } else { LABEL }),
                        text(short(
                            if group.key == ChatGroup::Ungrouped {
                                lang.tr("Other chats")
                            } else {
                                &group.name
                            },
                            18
                        ))
                        .size(14)
                        .width(Fill)
                        .wrapping(iced::widget::text::Wrapping::None),
                        text(group.rows.len().to_string()).size(12).color(DIM)
                    ]
                    .align_y(Center)
                    .spacing(6);
                    if !open
                        && !self.mission.unread.is_empty()
                        && group
                            .rows
                            .iter()
                            .any(|&i| self.mission.unread.contains_key(&d.chats[i].id))
                    {
                        label = label.push(inbox::dot(ACCENT));
                    }
                    let mut header = row![button(label)
                        .padding([7, 7])
                        .width(Fill)
                        .clip(true)
                        .style(|_, st| btn(Color::TRANSPARENT, TEXT, st))
                        .on_press(Msg::Expand(group.key.clone(), !open))]
                    .align_y(Center);
                    if group.key != ChatGroup::Ungrouped {
                        let anchor =
                            iced::widget::Id::from(format!("project-options-{:?}", group.key));
                        header = header.push(
                            container(more_button(
                                lang.tr("Project options"),
                                Msg::GroupOptions(group.key.clone(), anchor.clone()),
                            ))
                            .id(anchor)
                            .width(drag::OPTIONS_WIDTH),
                        );
                    }
                    list = list.push(Row::Group(group.key.clone(), open), header);
                    if open {
                        for &i in &group.rows {
                            list = list.push(
                                Row::Chat(d.chats[i].id, group.key.clone()),
                                chat_item(i, false, "group"),
                            );
                        }
                    }
                }
                if pinned {
                    list = list.push(Row::Plain, iced::widget::Space::new().height(10));
                }
            }
            if d.groups.is_empty() {
                list = list.push(
                    Row::Plain,
                    container(note(lang.tr("Chats will appear here."))).padding(9),
                );
            }
        }
        let mut footer = column![].spacing(5);
        if !d.graph.workspaces.is_empty() {
            let projects = d
                .graph
                .workspaces
                .iter()
                .map(|w| Choice(w.id, short(&w.name, 26)))
                .collect();
            footer = footer.push(iced::widget::rule::horizontal(6)).push(
                row![
                    icon(Icon::Folder, DIM),
                    chooser(
                        projects,
                        s.project,
                        lang.tr("Agent project"),
                        |id| Msg::Select(Selection {
                            project: Some(id),
                            ..Selection::default()
                        }),
                        14
                    ),
                    icon_button(
                        Icon::Plus,
                        lang.tr("Add an AI agent"),
                        Msg::Open(Dialog::Agent(None))
                    )
                ]
                .align_y(Center)
                .spacing(3),
            );
        }
        footer = footer.push(self.limits.indicators());
        container(column![header, list.view(), footer].spacing(10))
            .padding([12, 10])
            .height(Fill)
            .width(264)
            .style(|_| surface(SIDE, 0.))
            .into()
    }
}
