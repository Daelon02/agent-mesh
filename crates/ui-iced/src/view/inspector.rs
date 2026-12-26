use super::*;
use iced::widget::column;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Lineage,
    Memory,
    Artifacts,
}

impl App {
    pub(super) fn inspector_view(&self, d: &Data, id: ChatId, page: InspectorTab) -> Ui<'_> {
        let lang = self.language();
        let Some(chat) = d.chat(id) else {
            return note(lang.tr("Chat unavailable"));
        };
        let header = row![
            title(lang.tr("Inspector"), 16),
            horizontal_space(),
            icon_button(
                Icon::Close,
                lang.tr("Close inspector"),
                Msg::ToggleInspector(id)
            )
        ]
        .height(44)
        .align_y(Center);
        let mut tabs = row![].spacing(4);
        for (label, kind) in [
            (lang.tr("Lineage"), InspectorTab::Lineage),
            (lang.tr("Memory"), InspectorTab::Memory),
            (lang.tr("Artifacts"), InspectorTab::Artifacts),
        ] {
            tabs = tabs.push(tab(label, Msg::Inspect(id, kind), kind == page));
        }
        let content = match page {
            InspectorTab::Lineage => column![self.summary_panel(id), lineage(lang, d, chat)]
                .spacing(12)
                .into(),
            InspectorTab::Memory => self.memory_panel(d, chat),
            InspectorTab::Artifacts => artifacts(lang, d, chat),
        };
        let body = column![
            header,
            tabs,
            container(note(short(&chat.title, 34))).padding([12, 2]),
            scrollable(container(content).padding(iced::Padding::default().right(6).bottom(16)))
                .height(Fill)
        ];
        container(body)
            .width(290)
            .height(Fill)
            .padding([0, 13])
            .style(|_| surface(SIDE, 0.))
            .into()
    }
}

fn lineage(lang: UiLanguage, d: &Data, chat: &ChatThread) -> Ui<'static> {
    let agent = chat.agent_id;
    let mut list = column![].width(Fill).spacing(9);
    let mut related = HashMap::new();
    for m in d.history.get(&chat.id).into_iter().flatten() {
        for link in d.links.get(&m.id).into_iter().flatten() {
            related.insert(
                link.edge,
                if link.source_chat == chat.id {
                    link.target_chat
                } else {
                    link.source_chat
                },
            );
        }
    }
    let mut latest = HashMap::new();
    for c in &d.chats {
        latest.entry(c.agent_id).or_insert(c);
    }
    for incoming in [true, false] {
        if !incoming {
            list = list.push(
                container(
                    column![
                        row![
                            inbox::dot(ACCENT),
                            title(short(d.name(lang, agent), 24), 15)
                        ]
                        .align_y(Center)
                        .spacing(8),
                        text(lang.tr("Current agent")).color(MUTED).size(12)
                    ]
                    .spacing(5),
                )
                .width(Fill)
                .padding(12)
                .style(|_| container::Style {
                    border: Border {
                        color: Color { a: 0.46, ..ACCENT },
                        width: 1.,
                        radius: 10.into(),
                    },
                    ..surface(PANEL, 10.)
                }),
            );
        }
        list = list.push(section(if incoming {
            lang.tr("Incoming")
        } else {
            lang.tr("Outgoing")
        }));
        let mut empty = true;
        for edge in &d.graph.edges {
            let (from, to) = (edge.source_agent_id, edge.target_agent_id);
            let other = if incoming && to == agent {
                from
            } else if !incoming && from == agent {
                to
            } else {
                continue;
            };
            empty = false;
            let (label, color) = graph::edge_label(lang, edge);
            let target = related
                .get(&edge.id)
                .and_then(|id| d.chat(*id))
                .or_else(|| latest.get(&other).copied());
            let jump = target.map_or(Msg::ChooseAgent(other), |c| Msg::ChooseChat(c.id));
            let line = row![
                text(if incoming { "←" } else { "→" }).color(color).size(17),
                text(short(d.name(lang, other), 16)).size(14).width(Fill),
                badge(label, color)
            ]
            .align_y(Center)
            .spacing(7);
            let caption =
                target.map_or_else(|| lang.tr("Open agent").into(), |c| short(&c.title, 28));
            list = list.push(
                button(
                    column![
                        line,
                        row![
                            text(caption).size(13).color(MUTED).width(Fill),
                            icon(Icon::Right, MUTED)
                        ]
                        .align_y(Center)
                    ]
                    .spacing(6),
                )
                .width(Fill)
                .padding(10)
                .style(|_, st| btn(PANEL, TEXT, st))
                .on_press(jump),
            );
        }
        if empty {
            list = list.push(note(if incoming {
                lang.tr("No incoming connections")
            } else {
                lang.tr("No outgoing connections")
            }));
        }
    }
    let approvals: Vec<_> = d
        .graph
        .pending_approvals
        .iter()
        .filter(|p| p.source_agent_id == agent || p.target_agent_id == agent)
        .collect();
    if !approvals.is_empty() {
        list = list.push(section(lang.tr("Pending approvals")));
        for p in approvals {
            let id = p.source_message_id;
            let mut card = column![text(format!(
                "{} → {}",
                short(d.name(lang, p.source_agent_id), 13),
                short(d.name(lang, p.target_agent_id), 13)
            ))
            .color(AMBER)
            .size(14)]
            .spacing(8);
            if let Some(content) = d.graph.approval_previews.get(&id) {
                card = card.push(text(short(content, 95)).color(MUTED).size(13));
            }
            card = card.push(
                row![
                    action(
                        lang.tr("Approve"),
                        Msg::Run(Action::Approve(
                            id,
                            p.edge_id,
                            d.visible_target(p.target_agent_id)
                        ))
                    ),
                    danger(lang.tr("Reject"), Msg::Run(Action::Reject(id, p.edge_id)))
                ]
                .spacing(6),
            );
            list = list.push(
                container(card)
                    .padding(10)
                    .width(Fill)
                    .style(|_| panel(PANEL)),
            );
        }
    }
    list.push(link(lang.tr("Open graph"), Msg::Tab(Tab::Graph)))
        .into()
}

fn artifact_card(
    lang: UiLanguage,
    body: Ui<'static>,
    open: Msg,
    copy: Option<Msg>,
    source: artifact::Source,
) -> Ui<'static> {
    let item = button(body)
        .padding(10)
        .width(Fill)
        .style(|_, s| btn(PANEL, TEXT, s))
        .on_press(open.clone());
    let mut controls = row![
        message_action(lang.tr("Preview").into(), open),
        horizontal_space()
    ]
    .spacing(2)
    .align_y(Center);
    if let Some(copy) = copy {
        controls = controls.push(message_action(lang.tr("Copy").into(), copy));
    }
    controls = controls.push(message_action(
        lang.tr("Save as…").into(),
        Msg::Artifact(artifact::Input::Save(source)),
    ));
    container(column![item, container(controls).padding([1, 5])])
        .padding(2)
        .width(Fill)
        .style(|_| panel(PANEL))
        .into()
}

fn artifacts(lang: UiLanguage, d: &Data, chat: &ChatThread) -> Ui<'static> {
    use artifact::{Input, Source};
    let mut files = column![].spacing(8);
    let mut code = column![].spacing(8);
    let (mut nf, mut nc) = (0, 0);
    for msg in d.history.get(&chat.id).into_iter().flatten().rev() {
        for (label, body) in d.code.get(&msg.id).into_iter().flatten() {
            nc += 1;
            let source = Source::Code {
                label: label.clone(),
                body: Arc::clone(body),
            };
            let sample = body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or_default();
            let line = row![
                text(short(
                    if label == "Code" {
                        lang.tr("Code")
                    } else {
                        label
                    },
                    25
                ))
                .size(14)
                .width(Fill),
                icon(Icon::Right, MUTED)
            ]
            .align_y(Center);
            let card = column![
                line,
                text(short(sample.trim(), 28))
                    .size(12)
                    .font(Font::MONOSPACE)
                    .color(MUTED)
            ]
            .spacing(7);
            code = code.push(artifact_card(
                lang,
                card.into(),
                Msg::Artifact(Input::Open(source.clone())),
                Some(Msg::CopyCode(Arc::clone(body))),
                source,
            ));
        }
        for (index, file) in d.attachments.get(&msg.id).into_iter().flatten().enumerate() {
            let Ok(ordinal) = u32::try_from(index) else {
                continue;
            };
            nf += 1;
            let source = Source::File {
                message: msg.id,
                ordinal,
                name: file.name.clone(),
            };
            let mut line = row![].spacing(9).align_y(Center);
            let (open, copy) = if let Some(image) = &file.image {
                line = line.push(iced::widget::image(image.clone()).width(42).height(42));
                (
                    Msg::Viewer(viewer::Input::Open(viewer::Target::Sent(msg.id, index))),
                    None,
                )
            } else {
                let ext = std::path::Path::new(&file.name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("TXT");
                line = line.push(badge(short(ext, 5).to_uppercase(), ACCENT));
                (
                    Msg::Artifact(Input::Open(source.clone())),
                    Some(Msg::Artifact(Input::CopyFile(msg.id, ordinal))),
                )
            };
            line = line
                .push(
                    column![
                        text(short(&file.name, 22)).size(14),
                        text(localized!(lang, "{} KB", "{} КБ", file.size.div_ceil(1024)))
                            .size(12)
                            .color(MUTED)
                    ]
                    .spacing(4)
                    .width(Fill),
                )
                .push(icon(Icon::Right, MUTED));
            files = files.push(artifact_card(lang, line.into(), open, copy, source));
        }
    }
    let mut list = column![].spacing(12).width(Fill);
    let outputs = d
        .outputs
        .get(&chat.id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !outputs.is_empty() {
        list = list.push(section(lang.tr("Tool Outputs")));
        for item in outputs {
            let src = Source::Tool(chat.id, item.call_id);
            list = list.push(artifact_card(
                lang,
                column![
                    title(short(&item.label, 26), 14),
                    note(format!(
                        "{} · {}",
                        lang.tr("Run"),
                        short(&item.run_id.to_string(), 16)
                    ))
                ]
                .spacing(3)
                .into(),
                Msg::Artifact(Input::Open(src.clone())),
                Some(Msg::Artifact(Input::CopyTool(chat.id, item.call_id))),
                src,
            ));
        }
    }
    if nc > 0 {
        list = list
            .push(section(&localized!(
                lang,
                "Code blocks · {nc}",
                "Блоки коду · {nc}"
            )))
            .push(code);
    }
    if nf > 0 {
        list = list
            .push(section(&localized!(
                lang,
                "Attachments · {nf}",
                "Вкладення · {nf}"
            )))
            .push(files);
    }
    if outputs.is_empty() && nc + nf == 0 {
        list = list.push(note(
            lang.tr("Code blocks and attachments from this chat will appear here."),
        ));
    }
    list.into()
}

pub(super) fn mention_menu(
    lang: UiLanguage,
    d: &Data,
    source: AgentId,
    chat: ChatId,
    input: &text_editor::Content,
) -> Option<Ui<'static>> {
    let line = input.lines().next()?.text;
    let filter = line.trim_start().strip_prefix('@')?.to_lowercase();
    if let Ok(Some((target, instruction))) = composer::mention(d, source, &line) {
        if !instruction.is_empty()
            || filter.ends_with(char::is_whitespace)
            || input.line_count() > 1
        {
            let mut strip = row![
                text(localized!(
                    lang,
                    "Handoff → {}",
                    "Передати → {}",
                    short(d.name(lang, target), 20)
                ))
                .size(13)
                .color(ACCENT),
                horizontal_space()
            ]
            .align_y(Center);
            let latest = d
                .history
                .get(&chat)?
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::Assistant);
            if let Some(p) = d.graph.pending_approvals.iter().find(|p| {
                p.source_chat_id == chat
                    && p.target_agent_id == target
                    && Some(p.source_message_id) == latest.map(|m| m.id)
            }) {
                strip = strip.push(message_action(
                    lang.tr("Approve & send").into(),
                    Msg::ConfirmHandoff(chat, p.source_message_id, p.edge_id),
                ));
            } else if latest.is_none() {
                strip = strip.push(note(lang.tr("No reply yet")));
            }
            return Some(container(strip).padding(6).into());
        }
    }
    if input.line_count() != 1 {
        return None;
    }
    let mut counts = HashMap::new();
    let projects: HashMap<_, _> = d
        .graph
        .workspaces
        .iter()
        .map(|w| (w.id, w.name.as_str()))
        .collect();
    for n in &d.graph.nodes {
        *counts.entry(n.agent.name.to_lowercase()).or_insert(0usize) += 1;
    }
    let mut list = column![section(lang.tr("Hand off last reply"))].spacing(3);
    let mut found = false;
    for n in &d.graph.nodes {
        let a = &n.agent;
        let kind = provider(a.provider_kind);
        let key = a.name.to_lowercase();
        if a.id == source
            || (!key.starts_with(&filter) && !kind.to_lowercase().starts_with(&filter))
        {
            continue;
        }
        let name = if counts[&key] > 1 {
            format!("{}#{}", a.name, a.id)
        } else {
            a.name.clone()
        };
        let project = projects.get(&a.workspace_id).copied().unwrap_or_default();
        found = true;
        list = list.push(
            button(
                row![
                    text(format!("@{}", short(&a.name, 20)))
                        .size(14)
                        .width(Fill),
                    text(format!("{kind} · {}", short(project, 14)))
                        .color(MUTED)
                        .size(12)
                ]
                .align_y(Center),
            )
            .padding([6, 8])
            .width(Fill)
            .on_press(Msg::Mention(chat, name))
            .style(|_, s| btn(PANEL, TEXT, s)),
        );
    }
    if !found {
        return Some(note(lang.tr("No matching agent")));
    }
    Some(
        container(scrollable(list).height(iced::Length::Shrink))
            .max_height(168)
            .padding(6)
            .style(|_| panel(PANEL))
            .into(),
    )
}

fn memory_kind(l: UiLanguage, k: MemoryKind) -> &'static str {
    l.tr(match k {
        MemoryKind::Decision => "Decision",
        MemoryKind::Constraint => "Constraint",
        MemoryKind::Stack => "Stack",
        MemoryKind::Pitfall => "Pitfall",
    })
}

impl App {
    fn memory_panel(&self, d: &Data, chat: &ChatThread) -> Ui<'_> {
        use memory::Input as M;
        let l = self.language();
        let id = chat.id;
        let tokens = d.budgets.get(&id).map_or(0, |b| b.memory_tokens);
        let mut list = column![
            title(l.tr("Project memory"), 16),
            note(localized!(
                l,
                "~{tokens} / 1500 tokens",
                "~{tokens} / 1500 токенів"
            )),
            note(l.tr("Shared with every agent in this project."))
        ]
        .spacing(9);
        if let Some(ed) = self.memory.as_ref().filter(|e| e.chat == id) {
            let kinds = [
                MemoryKind::Decision,
                MemoryKind::Constraint,
                MemoryKind::Stack,
                MemoryKind::Pitfall,
            ];
            list = list
                .push(pick(
                    kinds
                        .into_iter()
                        .map(|k| Choice(k, memory_kind(l, k).into()))
                        .collect(),
                    Some(ed.kind),
                    l.tr("Kind"),
                    |kind| Msg::Memory(M::Kind(kind)),
                ))
                .push(
                    text_input(l.tr("Title"), &ed.title)
                        .style(field_style)
                        .size(14)
                        .padding(8)
                        .on_input(|s| Msg::Memory(M::Title(s))),
                )
                .push(
                    text_editor(&ed.body)
                        .placeholder(l.tr("One concise rule, single line"))
                        .height(124)
                        .size(14)
                        .padding(8)
                        .on_action(|a| Msg::Memory(M::Body(a))),
                )
                .push(
                    row![
                        action(l.tr("Save"), Msg::Memory(M::Save)),
                        link(l.tr("Cancel"), Msg::Memory(M::Cancel))
                    ]
                    .spacing(6),
                );
        } else {
            list = list.push(soft(l.tr("+ Add"), Msg::Memory(M::New(id, None))));
        }
        let entries = d
            .agent(chat.agent_id)
            .and_then(|a| d.memory.get(&a.workspace_id));
        for entry in entries.into_iter().flatten() {
            list = list.push(
                container(
                    column![
                        text(memory_kind(l, entry.kind)).color(ACCENT).size(12),
                        title(entry.title.clone(), 14),
                        text(entry.content.clone()).size(13).width(Fill),
                        danger(l.tr("Delete"), Msg::Memory(M::Delete(entry.id)))
                    ]
                    .spacing(7),
                )
                .width(Fill)
                .padding(10)
                .style(|_| panel(PANEL)),
            );
        }
        list.into()
    }
}
