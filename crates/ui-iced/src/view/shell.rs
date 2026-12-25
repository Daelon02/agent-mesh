use super::*;
use iced::widget::{column, space::vertical as vertical_space, tooltip, Space};

const MENU_WIDTH: f32 = 240.;

fn nav(icon_kind: Icon, name: &str, selected: bool, action: Msg, count: usize) -> Ui<'static> {
    let fg = if selected { ACCENT } else { MUTED };
    let bg = if selected { RAISED } else { Color::TRANSPARENT };
    let mut face = stack![container(icon(icon_kind, fg)).center(38)];
    if count > 0 {
        let label = if count > 99 {
            "99+".into()
        } else {
            count.to_string()
        };
        face = face.push(
            container(
                container(text(label).size(10).color(BG))
                    .padding([1, 4])
                    .style(|_| surface(AMBER, 10.)),
            )
            .align_right(Fill),
        );
    }
    let item = button(face)
        .padding(0)
        .style(move |_, s| btn(bg, fg, s))
        .on_press(action);
    let indicator = container(Space::new().width(3).height(20)).style(move |theme: &Theme| {
        surface(
            if selected {
                theme.palette().primary
            } else {
                Color::TRANSPARENT
            },
            2.,
        )
    });
    tooltip(
        row![indicator, Space::new().width(4), item].align_y(Center),
        text(name.to_owned()).size(13),
        tooltip::Position::Right,
    )
    .gap(8)
    .padding(7)
    .style(|_| panel(PANEL))
    .into()
}

impl App {
    pub(super) fn navigation(&self) -> Ui<'static> {
        let lang = self.language();
        let g = &self.feed.data.graph;
        let count = self.mission.count(g, mission::Filter::All) + self.tool_requests().len();
        let route =
            |kind, label, tab, count| nav(kind, label, self.tab == tab, Msg::Tab(tab), count);
        let items = column![
            container(mark(30))
                .center_x(Fill)
                .height(44)
                .align_y(Center),
            route(Icon::Chat, lang.tr("Chats"), Tab::Chats, 0),
            route(Icon::Inbox, lang.tr("Inbox"), Tab::Inbox, count),
            route(Icon::Graph, lang.tr("Graph"), Tab::Graph, 0),
            route(Icon::Plugins, lang.tr("Plugins & MCP"), Tab::Plugins, 0),
            route(Icon::Knowledge, lang.tr("Knowledge"), Tab::Knowledge, 0),
            vertical_space(),
        ]
        .extend(self.remote.running().map(|_| {
            tooltip(
                container(inbox::dot(ACCENT)).center_x(Fill),
                text(lang.tr("Remote Control is running")).size(13),
                tooltip::Position::Right,
            )
            .style(|_| panel(PANEL))
            .into()
        }))
        .push(route(Icon::Logs, lang.tr("Logs"), Tab::Logs, 0))
        .push(route(
            Icon::Settings,
            if self.updates.available() {
                lang.tr("Update available")
            } else {
                lang.tr("Settings · Ctrl+,")
            },
            Tab::Settings,
            usize::from(self.updates.available()),
        ))
        .spacing(8)
        .padding([8, 0]);
        container(items)
            .width(52)
            .height(Fill)
            .style(|_| surface(RAIL, 0.))
            .into()
    }

    pub(super) fn approvals(&self, d: &Data) -> Ui<'static> {
        let lang = self.language();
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
                        badge(lang.tr("Approval"), AMBER),
                        link(
                            format!(
                                "{} → {}",
                                short(d.name(lang, p.source_agent_id), 18),
                                short(d.name(lang, p.target_agent_id), 18)
                            ),
                            jump
                        ),
                        horizontal_space(),
                        action(
                            lang.tr("Approve"),
                            Msg::Run(Action::Approve(
                                source,
                                edge,
                                d.visible_target(p.target_agent_id)
                            ))
                        ),
                        danger(lang.tr("Reject"), Msg::Run(Action::Reject(source, edge)))
                    ]
                    .spacing(8)
                    .align_y(Center),
                )
                .padding(7)
                .style(|_| panel(PANEL)),
            );
        }

        approvals.into()
    }

    fn split_button(&self, d: &Data, id: AgentId) -> Ui<'static> {
        let lang = self.language();
        let neighbors = d.neighbors(id);
        let open = d.selection.split.is_some();
        let (msg, hint) = if open {
            (Msg::Split(None), lang.tr("Single view"))
        } else if let Some(peer) = d.latest_neighbor(&neighbors) {
            (Msg::Split(Some(peer)), lang.tr("Split view"))
        } else if neighbors.is_empty() {
            (Msg::Tab(Tab::Graph), lang.tr("Link agents to enable Split"))
        } else {
            let choices = d
                .graph
                .nodes
                .iter()
                .filter(|n| neighbors.contains(&n.agent.id))
                .map(|n| {
                    Choice(
                        n.agent.id,
                        localized!(
                            lang,
                            "New chat · {}",
                            "Новий чат · {}",
                            short(&n.agent.name, 20)
                        ),
                    )
                })
                .collect();
            return container(rail::chooser(
                choices,
                None,
                lang.tr("Split"),
                |id| Msg::Run(Action::NewSplit(id)),
                13,
            ))
            .width(80)
            .into();
        };
        let mut label = row![icon(Icon::Split, if open { ACCENT } else { MUTED })]
            .align_y(Center)
            .spacing(6);
        if !open {
            label = label.push(text(lang.tr("Split")).size(13));
        }
        rail::tip(
            button(label)
                .padding(6)
                .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                .on_press(msg)
                .into(),
            hint,
        )
    }

    pub(super) fn chat_header(
        &self,
        d: &Data,
        agent: &AgentConfig,
        chat: Option<ChatId>,
    ) -> Ui<'static> {
        let lang = self.language();
        let id = agent.id;
        let split = d.selection.split.is_some();
        let second = split && chat == d.selection.split;
        let name = chat
            .and_then(|c| d.chat(c))
            .map_or(agent.name.as_str(), |c| &c.title);
        let label: Ui<'static> = if second {
            let peers = d.neighbors(d.selection.agent.unwrap_or(id));
            let choices = d
                .chats
                .iter()
                .filter(|c| {
                    Some(c.id) != d.selection.chat
                        && (peers.contains(&c.agent_id) || Some(c.agent_id) == d.selection.agent)
                })
                .map(|c| Choice(c.id, short(&c.title, 22)))
                .collect();
            container(rail::chooser(
                choices,
                chat,
                lang.tr("Linked chat"),
                |id| Msg::Split(Some(id)),
                14,
            ))
            .max_width(168)
            .width(Fill)
            .clip(true)
            .into()
        } else {
            let title = text(short(name, if split { 16 } else { 38 }))
                .size(15)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .wrapping(text::Wrapping::None)
                .shaping(text::Shaping::Advanced);
            rail::tip(
                container(title)
                    .width(if split { Fill } else { iced::Length::Shrink })
                    .max_width(if split { 164 } else { 240 })
                    .clip(true)
                    .into(),
                short(name, 90),
            )
        };
        let model = chat
            .and_then(|c| d.model(c))
            .map_or(lang.tr("Default"), |model| {
                d.models
                    .get(&id)
                    .and_then(|items| items.iter().find(|m| m.model_id == *model))
                    .map_or(model.0.as_str(), |m| m.display_name.as_str())
            });
        let (state, color) = if chat.is_some_and(|c| d.active(c)) {
            (lang.tr("Streaming"), ACCENT)
        } else {
            d.graph
                .nodes
                .iter()
                .find(|n| n.agent.id == id)
                .map_or((lang.tr("Idle"), MUTED), |n| match n.state {
                    RunState::Completed | RunState::Cancelled | RunState::Streaming => {
                        (lang.tr("Idle"), MUTED)
                    }
                    _ => status(lang, &n.state),
                })
        };
        let api = agent.auth_mode.channel() == AuthChannel::ApiKey;
        let vendor = agent_provider(agent);
        let model_label = format!(
            "{} · {}",
            vendor.strip_suffix(" · API").unwrap_or(vendor),
            model
        );
        let pill = row![
            container(Space::new().width(6).height(6)).style(move |_| surface(color, 3.)),
            model::caption(
                short(&model_label, if split { 24 } else { 32 }),
                split,
                chat.is_some()
            )
        ]
        .align_y(Center);
        let pill = rail::tip(
            container(pill)
                .padding([4, 9])
                .clip(true)
                .style(|_| surface(PANEL, 13.))
                .into(),
            format!("{model_label} · {state}"),
        );
        let mut bar = row![label].align_y(Center).spacing(5);
        if api {
            bar = bar.push(badge("API", MANUAL))
        }
        let count = d
            .graph
            .kb_agent_links
            .iter()
            .filter(|l| l.agent_id == id)
            .count();
        if count > 0 {
            bar = bar.push(badge(format!("KB · {count}"), MANUAL));
        }
        bar = bar.push(pill);
        if let Some(c) = chat {
            let pin = d.prefs.get(&c).is_some_and(|p| p.pinned);
            bar = bar.push(rail::tip(
                button(icon(Icon::Pin, if pin { ACCENT } else { MUTED }))
                    .padding(5)
                    .on_press(Msg::Pin(c, !pin))
                    .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                    .into(),
                if pin {
                    lang.tr("Unpin chat")
                } else {
                    lang.tr("Pin chat")
                },
            ));
        }
        let mut bar = row![container(bar).width(Fill)].align_y(Center).spacing(5);
        if !split && self.needs_login(agent) {
            bar = bar.push(self.login_button(agent));
        }
        if !second {
            bar = bar.push(self.split_button(d, id));
        }
        if let Some(chat) = chat {
            let active = self.inspector.is_some_and(|(current, _)| current == chat);
            let fg = if active { ACCENT } else { MUTED };
            let mut label = row![icon(Icon::Inspector, fg)].align_y(Center).spacing(5);
            if !split && !active {
                label = label.push(text(lang.tr("Inspector")).size(13));
            }
            bar = bar.push(rail::tip(
                button(label)
                    .on_press(Msg::ToggleInspector(chat))
                    .padding(5)
                    .style(move |_, st| {
                        btn(if active { RAISED } else { Color::TRANSPARENT }, fg, st)
                    })
                    .into(),
                lang.tr("Inspector"),
            ));
        }
        let anchor = iced::widget::Id::from(format!("agent-menu-{id}-{second}"));
        bar = bar.push(
            container(rail::more_button(
                lang.tr("Agent menu"),
                Msg::AgentOptions(id, anchor.clone()),
            ))
            .id(anchor),
        );
        container(bar)
            .padding([0, 12])
            .height(44)
            .align_y(Center)
            .width(Fill)
            .into()
    }

    fn needs_login(&self, a: &AgentConfig) -> bool {
        let session = match &a.auth_mode {
            AuthMode::OAuth { session, .. }
            | AuthMode::Subscription { session }
            | AuthMode::WebSubscription { session, .. } => session,
            _ => return false,
        };
        !self.signing_in.contains_key(&a.id)
            && !self
                .feed
                .data
                .visible_target(a.id)
                .is_some_and(|id| self.feed.data.active(id))
            && (*session != SessionState::Ready
                || self.feed.data.models.get(&a.id).is_none_or(Vec::is_empty))
    }

    fn login_button(&self, a: &AgentConfig) -> Ui<'static> {
        let lang = self.language();
        let login = button(text(lang.tr("Login")).size(13))
            .padding([5, 10])
            .style(|theme: &Theme, s| btn(SELECTED, theme.palette().primary, s))
            .on_press(Msg::Run(Action::Login(a.id)));
        if a.provider_kind == ProviderKind::ClaudeDesktop {
            rail::tip(
                login.into(),
                lang.tr("Claude Code requires Pro, Max or Ultra. Claude Free is unsupported."),
            )
        } else {
            login.into()
        }
    }

    pub(super) fn login_banner(&self, a: &AgentConfig, split: bool) -> Option<Ui<'static>> {
        let lang = self.language();
        if let Some(login) = self.signing_in.get(&a.id) {
            let mut bar = row![
                note(login_status(lang, login.stage, a.provider_kind)),
                horizontal_space()
            ]
            .align_y(Center);
            if login.stage == LoginStage::Browser {
                bar = bar.push(soft(lang.tr("Cancel"), Msg::CancelLogin(a.id)));
            }
            Some(container(bar).padding([4, 12]).into())
        } else if split && self.needs_login(a) {
            Some(
                row![horizontal_space(), self.login_button(a)]
                    .padding([0, 12])
                    .into(),
            )
        } else {
            None
        }
    }

    pub(super) fn agent_popup<'a>(
        &self,
        agent: &AgentConfig,
        anchor: iced::Rectangle,
        base: impl Into<Ui<'a>>,
    ) -> Ui<'a> {
        let lang = self.language();
        let id = agent.id;
        let item = |label: &str, action| {
            button(text(label.to_owned()).size(14))
                .padding([8, 10])
                .width(Fill)
                .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                .on_press(Msg::Run(action))
        };
        let mut options = column![
            container(title(short(&agent.name, 23), 14)).padding([6, 10]),
            iced::widget::rule::horizontal(8),
            item(lang.tr("Refresh Models"), Action::Models(id)),
            item(lang.tr("Health"), Action::Health(id))
        ]
        .spacing(2);
        if !self.signing_in.contains_key(&id) {
            match agent.auth_mode.channel() {
                AuthChannel::OAuth | AuthChannel::Subscription => {
                    options = options
                        .push(iced::widget::rule::horizontal(8))
                        .push(item(lang.tr("Login"), Action::Login(id)))
                        .push(item(lang.tr("Logout"), Action::Logout(id)))
                }
                AuthChannel::WebSubscription => {
                    options = options.push(item(lang.tr("Login in Chrome"), Action::Login(id)))
                }
                _ => {}
            }
        }
        options = options
            .push(iced::widget::rule::horizontal(8))
            .push(
                button(text(lang.tr("Edit agent")).size(14))
                    .padding([8, 10])
                    .width(Fill)
                    .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                    .on_press(Msg::Open(Dialog::Agent(Some(id)))),
            )
            .push(
                button(text(lang.tr("Delete agent")).size(14))
                    .padding([8, 10])
                    .width(Fill)
                    .style(|_, s| btn(Color::TRANSPARENT, RED, s))
                    .on_press(Msg::Open(Dialog::Remove(Entity::Agent(id)))),
            );
        let menu = container(options)
            .width(MENU_WIDTH)
            .padding(7)
            .style(|_| panel(PANEL));
        let dismiss = iced::widget::mouse_area(Space::new().width(Fill).height(Fill))
            .on_press(Msg::Close)
            .on_right_press(Msg::Close)
            .on_scroll(|_| Msg::Close);
        let pos = iced::Padding::default()
            .left((anchor.x + anchor.width - MENU_WIDTH).max(0.))
            .top(anchor.y + anchor.height + 4.);
        stack![
            backdrop::behind_menu(base),
            dismiss,
            container(opaque(menu)).padding(pos)
        ]
        .into()
    }
}
