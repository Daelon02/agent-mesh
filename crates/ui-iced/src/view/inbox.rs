use super::*;
use iced::widget::{column, Space};
use mission::{Filter, Outcome};

pub(super) fn dot(color: Color) -> Ui<'static> {
    container(Space::new().width(7).height(7))
        .style(move |_| surface(color, 4.))
        .into()
}

fn small(label: &str, color: Color, bg: Color, msg: Msg) -> Ui<'static> {
    button(text(label.to_owned()).size(13))
        .padding([6, 9])
        .style(move |_, s| btn(bg, color, s))
        .on_press(msg)
        .into()
}

fn preview(value: &str) -> Ui<'static> {
    text(value.split_whitespace().collect::<Vec<_>>().join(" "))
        .size(14)
        .color(MUTED)
        .into()
}

fn chat_title(lang: UiLanguage, d: &Data, id: ChatId, compact: bool) -> String {
    let Some(chat) = d.chat(id) else {
        return lang.tr("New conversation").into();
    };
    format!(
        "{}  /  {}",
        short(d.name(lang, chat.agent_id), if compact { 16 } else { 28 }),
        short(&chat.title, if compact { 26 } else { 60 })
    )
}

impl App {
    pub(super) fn inbox(&self, d: &Data) -> Ui<'static> {
        let lang = self.language();
        let heading = column![
            title(lang.tr("Mission Control"), 24),
            note(lang.tr("Activity across all projects"))
        ]
        .spacing(6);
        container(
            column![heading, self.activity_panel(d, false)]
                .spacing(22)
                .width(Fill)
                .max_width(800),
        )
        .padding(32)
        .center_x(Fill)
        .height(Fill)
        .into()
    }

    pub(super) fn waiting_card(&self, d: &Data, w: &orchestrator::FanInWaiting) -> Ui<'static> {
        let lang = self.language();
        let label = localized!(
            lang,
            "Waiting · {}/{}",
            "Очікування · {}/{}",
            w.received,
            w.expected
        );
        container(
            row![
                column![
                    text(label).size(12).color(AMBER),
                    title(short(d.name(lang, w.target_agent_id), 16), 14)
                ]
                .spacing(4)
                .width(Fill),
                soft(
                    lang.tr("Run now"),
                    Msg::Run(Action::Flush(w.target_agent_id))
                )
            ]
            .align_y(Center),
        )
        .width(Fill)
        .padding(10)
        .style(|_| panel(PANEL))
        .into()
    }
    pub(super) fn activity_panel(&self, d: &Data, compact: bool) -> Ui<'static> {
        let lang = self.language();
        let mission = &self.mission;
        let filter = mission.filter;
        let tools = self.tool_requests();
        let count_for = |kind: Filter| {
            mission.count(&d.graph, kind)
                + if kind.includes(Filter::Approvals) {
                    tools.len()
                } else {
                    0
                }
        };
        let pill = |label: &str, kind| {
            let count = count_for(kind);
            let selected = filter == kind;
            let bg = if selected { LINE } else { Color::TRANSPARENT };
            let fg = if selected { TEXT } else { MUTED };
            button(
                row![
                    text(label.to_owned()).size(13),
                    text(count)
                        .size(12)
                        .color(if selected { ACCENT } else { MUTED })
                ]
                .spacing(8)
                .align_y(Center),
            )
            .padding([7, 12])
            .on_press(Msg::Filter(kind))
            .style(move |_, s| {
                let mut style = btn(bg, fg, s);
                style.border.radius = 16.into();
                style
            })
        };
        let left = row![
            pill(lang.tr("All"), Filter::All),
            pill(lang.tr("Approvals"), Filter::Approvals)
        ]
        .spacing(4);
        let right = row![
            pill(lang.tr("Running"), Filter::Running),
            pill(lang.tr("Unread"), Filter::Unread)
        ]
        .spacing(4);
        let filters: Ui<'static> = if compact {
            column![left, right].spacing(4).into()
        } else {
            row![left, right].spacing(4).into()
        };
        let mut cards = column![].spacing(10).width(Fill);
        let padding = if compact { 12 } else { 16 };
        if filter.includes(Filter::Running) {
            for w in &d.graph.fan_in_waiting {
                cards = cards.push(self.waiting_card(d, w));
            }
        }
        if filter.includes(Filter::Approvals) {
            for v in &d.graph.verification_approvals {
                let approve = small(
                    lang.tr("Approve Check"),
                    ACCENT,
                    RAISED,
                    Msg::Run(Action::Check(v.id, true)),
                );
                let reject = small(
                    lang.tr("Reject Check"),
                    RED,
                    RAISED,
                    Msg::Run(Action::Check(v.id, false)),
                );
                let buttons: Ui<'static> = if compact {
                    column![approve, reject].spacing(6).into()
                } else {
                    row![approve, reject].spacing(8).into()
                };
                let body = column![
                    text(lang.tr("Verification gate")).size(13).color(AMBER),
                    title(chat_title(lang, d, v.chat_id, compact), 15),
                    text(
                        std::iter::once(&v.program)
                            .chain(&v.args)
                            .map(|s| if s.contains(char::is_whitespace) || s.is_empty() {
                                format!("{s:?}")
                            } else {
                                s.to_owned()
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                    .font(iced::Font::MONOSPACE)
                    .size(14)
                    .wrapping(text::Wrapping::WordOrGlyph),
                    text(v.working_dir.clone())
                        .size(13)
                        .color(MUTED)
                        .wrapping(text::Wrapping::WordOrGlyph),
                    buttons
                ]
                .spacing(9);
                cards = cards.push(
                    container(body)
                        .padding(padding)
                        .width(Fill)
                        .style(|_| panel(PANEL)),
                );
            }
            for call in &tools {
                let decision = |yes| Msg::Plugin(plugins::Input::Decide(call.id, yes));
                cards = cards.push(
                    container(
                        column![
                            text(lang.tr("Pending Approval")).size(12).color(AMBER),
                            title(short(&call.label, 72), 15),
                            note(chat_title(lang, d, call.chat, compact)),
                            preview(&call.fields.join(", ")),
                            row![
                                small(lang.tr("Approve Tool"), BG, ACCENT, decision(true)),
                                small(lang.tr("Reject Tool"), RED, RAISED, decision(false)),
                                small(
                                    lang.tr("Open Chat"),
                                    TEXT,
                                    RAISED,
                                    Msg::ChooseChat(call.chat)
                                )
                            ]
                            .spacing(6)
                            .wrap()
                        ]
                        .spacing(8)
                        .width(Fill),
                    )
                    .padding(padding)
                    .style(|_| panel(PANEL)),
                );
            }
            for p in &d.graph.pending_approvals {
                let source = p.source_message_id;
                let edge = p.edge_id;
                let limit = if compact { 14 } else { 38 };
                let names = format!(
                    "{} → {}",
                    short(d.name(lang, p.source_agent_id), limit),
                    short(d.name(lang, p.target_agent_id), limit)
                );
                let mut body = column![
                    text(lang.tr("Pending Approval")).size(12).color(AMBER),
                    title(names, 15)
                ]
                .width(Fill)
                .spacing(9);
                if let Some(content) = d.graph.approval_previews.get(&source) {
                    body = body.push(preview(content));
                }
                let actions = row![
                    small(
                        lang.tr("Approve"),
                        BG,
                        ACCENT,
                        Msg::Run(Action::Approve(
                            source,
                            edge,
                            d.visible_target(p.target_agent_id)
                        ))
                    ),
                    small(
                        lang.tr("Reject"),
                        RED,
                        RAISED,
                        Msg::Run(Action::Reject(source, edge))
                    ),
                    horizontal_space(),
                    small(
                        lang.tr("Open Chat"),
                        TEXT,
                        RAISED,
                        Msg::ChooseChat(p.source_chat_id)
                    )
                ]
                .spacing(6)
                .align_y(Center);
                let stripe =
                    container(Space::new().width(3).height(Fill)).style(|_| surface(AMBER, 3.));
                cards = cards.push(
                    container(stack![
                        container(body.push(actions)).padding(padding),
                        stripe
                    ])
                    .padding(3)
                    .style(|_| panel(PANEL)),
                );
            }
        }
        if filter.includes(Filter::Running) {
            for run in &d.graph.runs {
                let stage =
                    self.feed
                        .drafts
                        .get(&run.run_id)
                        .map_or(lang.tr("Streaming"), |draft| {
                            if draft.stage == providers::ReplyStage::Writing {
                                lang.tr("Streaming")
                            } else {
                                stage_name(lang, draft.stage)
                            }
                        });
                let status = row![
                    dot(ACCENT),
                    text(stage).size(13).color(ACCENT),
                    horizontal_space(),
                    small(
                        lang.tr("Stop"),
                        TEXT,
                        RAISED,
                        Msg::Run(Action::Cancel(run.chat_id))
                    )
                ]
                .align_y(Center)
                .spacing(8);
                let jump = button(
                    column![status, title(chat_title(lang, d, run.chat_id, compact), 15)]
                        .spacing(6),
                )
                .padding(padding)
                .width(Fill)
                .style(|_, s| btn(PANEL, TEXT, s))
                .on_press(Msg::ChooseChat(run.chat_id));
                cards = cards.push(jump);
            }
        }
        if filter.includes(Filter::Unread) {
            let mut unread: Vec<_> = mission.unread.iter().collect();
            unread.sort_unstable_by_key(|(id, (run, _))| std::cmp::Reverse((run.0, id.0)));
            for (&id, (_, outcome)) in unread {
                let (label, color, detail) = match outcome {
                    Outcome::Completed(s) => (lang.tr("Completed"), ACCENT, s),
                    Outcome::Failed(s) => (lang.tr("Failed"), RED, s),
                };
                let status = row![
                    dot(color),
                    text(label).size(13).color(color),
                    horizontal_space(),
                    icon(Icon::Right, MUTED)
                ]
                .spacing(8)
                .align_y(Center);
                let mut body =
                    column![status, title(chat_title(lang, d, id, compact), 15)].spacing(9);
                if !detail.is_empty() {
                    body = body.push(preview(detail));
                }
                cards = cards.push(
                    button(body)
                        .padding(padding)
                        .width(Fill)
                        .style(|_, s| btn(PANEL, TEXT, s))
                        .on_press(Msg::ChooseChat(id)),
                );
            }
        }
        if count_for(filter) == 0 {
            let label = match filter {
                Filter::All => lang.tr("All caught up"),
                Filter::Approvals => lang.tr("No pending approvals"),
                Filter::Running => lang.tr("No active conversations"),
                Filter::Unread => lang.tr("No unread replies"),
            };
            cards = cards.push(
                container(note(label))
                    .padding(24)
                    .center_x(Fill)
                    .style(|_| panel(PANEL)),
            );
        }
        let list =
            scrollable(container(cards).padding(iced::Padding::default().right(9))).height(Fill);
        column![filters, list]
            .spacing(14)
            .padding(if compact { 10 } else { 0 })
            .height(Fill)
            .into()
    }
}
