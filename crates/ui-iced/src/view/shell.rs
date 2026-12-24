use super::*;
use iced::widget::{column, tooltip, vertical_space, Space};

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
    let indicator = container(Space::new(3, 20))
        .style(move |_| surface(if selected { ACCENT } else { Color::TRANSPARENT }, 2.));
    tooltip(
        row![indicator, Space::with_width(4), item].align_y(Center),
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
        let g = &self.feed.data.graph;
        let count = g.pending_approvals.len() + g.runs.len();
        let route =
            |kind, label, tab, count| nav(kind, label, self.tab == tab, Msg::Tab(tab), count);
        let items = column![
            container(mark(30))
                .center_x(Fill)
                .height(44)
                .align_y(Center),
            route(Icon::Chat, "Chats", Tab::Chats, 0),
            route(Icon::Inbox, "Inbox", Tab::Inbox, count),
            route(Icon::Graph, "Graph", Tab::Graph, 0),
            vertical_space(),
            route(Icon::Logs, "Logs & Diagnostics", Tab::Logs, 0),
            nav(
                Icon::Settings,
                "Manage agents and projects",
                self.tab == Tab::Chats && self.nav.manage,
                Msg::Manage,
                0
            )
        ]
        .spacing(8)
        .padding([8, 0]);
        container(items)
            .width(52)
            .height(Fill)
            .style(|_| surface(RAIL, 0.))
            .into()
    }

    pub(super) fn approvals(&self, d: &Data) -> Ui<'static> {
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

        approvals.into()
    }

    pub(super) fn inbox(&self, d: &Data) -> Ui<'static> {
        let mut queue = column![
            title("Inbox", 24),
            note("Live activity across all projects")
        ]
        .spacing(14);
        if !d.graph.pending_approvals.is_empty() {
            queue = queue
                .push(section("Pending approval"))
                .push(self.approvals(d));
        }
        if !d.graph.runs.is_empty() {
            queue = queue.push(section("Active conversations"));
            for run in &d.graph.runs {
                let id = run.chat_id;
                let label = d.chat(id).map_or_else(
                    || "New conversation".to_owned(),
                    |c| {
                        format!(
                            "{}  /  {}",
                            short(d.name(c.agent_id), 20),
                            short(&c.title, 48)
                        )
                    },
                );
                let stage = self
                    .feed
                    .drafts
                    .get(&run.run_id)
                    .map_or("Streaming", |draft| stage_name(draft.stage));
                let card = row![
                    badge(stage, ACCENT),
                    link(label, Msg::ChooseChat(id)),
                    horizontal_space(),
                    icon_button(Icon::Stop, "Stop", Msg::Run(Action::Cancel(id)))
                ]
                .align_y(Center)
                .spacing(10);
                queue = queue.push(container(card).padding(10).style(|_| panel(PANEL)));
            }
        } else if d.graph.pending_approvals.is_empty() {
            queue = queue.push(
                container(note("No running chats or pending approvals."))
                    .padding(20)
                    .width(Fill)
                    .style(|_| panel(PANEL)),
            );
        }
        scrollable(
            container(queue.width(Fill).max_width(800))
                .padding(32)
                .center_x(Fill),
        )
        .height(Fill)
        .into()
    }

    fn split_button(&self, d: &Data, id: AgentId) -> Ui<'static> {
        let neighbors = d.neighbors(id);
        let open = d.selection.split.is_some();
        let (msg, hint) = if open {
            (Msg::Split(None), "Single view")
        } else if let Some(peer) = d
            .chats
            .iter()
            .filter(|c| neighbors.contains(&c.agent_id))
            .max_by_key(|c| (c.created_at, c.id.0))
        {
            (Msg::Split(Some(peer.id)), "Split view")
        } else if neighbors.is_empty() {
            (Msg::Tab(Tab::Graph), "Link agents to enable Split")
        } else {
            let choices = d
                .graph
                .nodes
                .iter()
                .filter(|n| neighbors.contains(&n.agent.id))
                .map(|n| {
                    Choice(
                        n.agent.id,
                        format!("New chat · {}", short(&n.agent.name, 20)),
                    )
                })
                .collect();
            return container(rail::chooser(
                choices,
                None,
                "Split",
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
            label = label.push(text("Split").size(13));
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
                .filter(|c| peers.contains(&c.agent_id))
                .map(|c| Choice(c.id, short(&c.title, 22)))
                .collect();
            container(rail::chooser(
                choices,
                chat,
                "Linked chat",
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
        let model = chat.and_then(|c| d.model(c)).map_or("Default", |model| {
            d.models
                .get(&id)
                .and_then(|items| items.iter().find(|m| m.model_id == *model))
                .map_or(model.0.as_str(), |m| m.display_name.as_str())
        });
        let (state, color) = if chat.is_some_and(|c| d.active(c)) {
            ("Streaming", ACCENT)
        } else {
            d.graph
                .nodes
                .iter()
                .find(|n| n.agent.id == id)
                .map_or(("Idle", MUTED), |n| match n.state {
                    RunState::Completed | RunState::Cancelled | RunState::Streaming => {
                        ("Idle", MUTED)
                    }
                    _ => status(&n.state),
                })
        };
        let model_label = format!("{} · {}", provider(agent.provider_kind), model);
        let pill = row![
            container(Space::new(6, 6)).style(move |_| surface(color, 3.)),
            text(short(&model_label, if split { 24 } else { 32 }))
                .size(12)
                .color(MUTED)
                .wrapping(text::Wrapping::None)
        ]
        .align_y(Center)
        .spacing(6);
        let pill = rail::tip(
            container(pill)
                .padding([4, 9])
                .max_width(if split { 166 } else { 226 })
                .clip(true)
                .style(|_| surface(PANEL, 13.))
                .into(),
            format!("{model_label} · {state}"),
        );
        let mut bar = row![label, pill].align_y(Center).spacing(5);
        if let Some(c) = chat {
            let pin = d.prefs.get(&c).is_some_and(|p| p.pinned);
            bar = bar.push(rail::tip(
                button(icon(Icon::Pin, if pin { ACCENT } else { MUTED }))
                    .padding(5)
                    .on_press(Msg::Pin(c, !pin))
                    .style(|_, s| btn(Color::TRANSPARENT, TEXT, s))
                    .into(),
                if pin { "Unpin chat" } else { "Pin chat" },
            ));
        }
        let mut bar = row![container(bar).width(Fill)].align_y(Center).spacing(5);
        if !split && self.needs_login(agent) {
            bar = bar.push(self.login_button(agent));
        }
        if !second {
            bar = bar.push(self.split_button(d, id));
        }
        let anchor = container::Id::new(format!("agent-menu-{id}"));
        bar = bar.push(
            container(rail::more_button(
                "Agent menu",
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
        let login = button(text("Login").size(13))
            .padding([5, 10])
            .style(|_, s| btn(SELECTED, ACCENT, s))
            .on_press(Msg::Run(Action::Login(a.id)));
        if a.provider_kind == ProviderKind::ClaudeDesktop {
            rail::tip(
                login.into(),
                "Claude Code requires Pro, Max or Ultra. Claude Free is unsupported.",
            )
        } else {
            login.into()
        }
    }

    pub(super) fn login_banner(&self, a: &AgentConfig, split: bool) -> Option<Ui<'static>> {
        if let Some(login) = self.signing_in.get(&a.id) {
            let mut bar = row![
                note(login_status(login.stage, a.provider_kind)),
                horizontal_space()
            ]
            .align_y(Center);
            if login.stage == LoginStage::Browser {
                bar = bar.push(soft("Cancel", Msg::CancelLogin(a.id)));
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
            iced::widget::horizontal_rule(8),
            item("Refresh Models", Action::Models(id)),
            item("Health", Action::Health(id))
        ]
        .spacing(2);
        if !self.signing_in.contains_key(&id) {
            match agent.auth_mode.channel() {
                AuthChannel::OAuth | AuthChannel::Subscription => {
                    options = options
                        .push(iced::widget::horizontal_rule(8))
                        .push(item("Login", Action::Login(id)))
                        .push(item("Logout", Action::Logout(id)))
                }
                AuthChannel::WebSubscription => {
                    options = options.push(item("Login in Chrome", Action::Login(id)))
                }
                _ => {}
            }
        }
        let menu = container(options)
            .width(MENU_WIDTH)
            .padding(7)
            .style(|_| panel(PANEL));
        let dismiss = iced::widget::mouse_area(Space::new(Fill, Fill))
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
