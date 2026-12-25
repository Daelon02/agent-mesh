use super::*;
use crate::kb::Input::*;
use iced::widget::column;
use Msg::Kb;

fn card(body: impl Into<Ui<'static>>) -> Ui<'static> {
    container(body.into())
        .width(Fill)
        .padding(16)
        .style(|_| surface(PANEL, 12.))
        .into()
}

impl App {
    fn kb_links(&self, id: KnowledgeBaseId, graph: bool) -> Ui<'static> {
        let l = self.language();
        let d = &self.feed.data.graph;
        let projects: HashMap<_, _> = d.workspaces.iter().map(|w| (w.id, &w.name)).collect();
        let mut agents: Vec<_> = d
            .nodes
            .iter()
            .map(|n| &n.agent)
            .filter(|a| !graph || self.graph.visible(Some(a.workspace_id)))
            .map(|a| {
                let ws = projects.get(&a.workspace_id).map_or("", |s| s.as_str());
                Choice(a.id, format!("{} / {}", short(ws, 13), short(&a.name, 18)))
            })
            .collect();
        let names: HashMap<_, _> = agents.iter().map(|c| (c.0, c.1.clone())).collect();
        let linked: HashSet<_> = d
            .kb_agent_links
            .iter()
            .filter(|a| a.collection_id == id)
            .map(|a| a.agent_id)
            .collect();
        agents.retain(|a| !linked.contains(&a.0));
        let selected = self
            .kb
            .agent
            .filter(|a| names.contains_key(a) && !linked.contains(a))
            .or_else(|| agents.first().map(|a| a.0));
        let mut body = column![
            title(l.tr("Enabled for agents"), 17),
            note(l.tr("Top-K limits the number of excerpts per request."))
        ]
        .spacing(10);
        if let Some(agent_id) = selected {
            let top_k = self.kb.k.unwrap_or(5);
            body = body
                .push(pick(agents, Some(agent_id), l.tr("Target agent"), |a| {
                    Kb(Agent(a))
                }))
                .push(
                    row![
                        pick(
                            (1..=20)
                                .map(|k| Choice(k, format!("Top-K · {k}")))
                                .collect(),
                            Some(top_k),
                            "Top-K",
                            |k| Kb(K(k))
                        ),
                        action(
                            l.tr("Connect"),
                            Kb(Link(KnowledgeAgentLink {
                                collection_id: id,
                                agent_id,
                                top_k
                            }))
                        )
                    ]
                    .spacing(8)
                    .align_y(Center),
                );
        } else if names.is_empty() {
            body = body.push(note(l.tr("No agents")))
        }
        for link in d.kb_agent_links.iter().filter(|a| a.collection_id == id) {
            let Some(name) = names.get(&link.agent_id) else {
                continue;
            };
            let binding = *link;
            body = body.push(text(format!("→ {name}")).size(14)).push(
                row![
                    pick(
                        (1..=20)
                            .map(|k| Choice(k, format!("Top-K · {k}")))
                            .collect(),
                        Some(link.top_k),
                        "Top-K",
                        move |top_k| Kb(Link(KnowledgeAgentLink { top_k, ..binding }))
                    ),
                    danger(l.tr("Unlink"), Kb(Unlink(id, link.agent_id)))
                ]
                .spacing(8)
                .align_y(Center),
            );
        }
        body.into()
    }

    pub(super) fn knowledge_panel(&self) -> Ui<'static> {
        let l = self.language();
        let choices: Vec<_> = self
            .feed
            .data
            .graph
            .knowledge_bases
            .iter()
            .filter(|c| c.workspace_id.is_none() || self.graph.visible(c.workspace_id))
            .map(|c| Choice(c.id, short(&c.name, 26)))
            .collect();
        let id = self
            .kb
            .graph
            .filter(|id| choices.iter().any(|c| c.0 == *id))
            .or_else(|| choices.first().map(|c| c.0));
        let mut body = column![title(l.tr("Knowledge"), 18)].spacing(14);
        if let Some(id) = id {
            body = body
                .push(pick(choices, Some(id), "KB", |id| Kb(Graph(id))))
                .push(self.kb_links(id, true));
        }
        body = body.push(soft(l.tr("Open Knowledge"), Kb(Select(id))));
        scrollable(container(body).width(Fill).padding(16))
            .height(Fill)
            .into()
    }

    pub(super) fn knowledge_view(&self) -> Ui<'static> {
        let l = self.language();
        let d = &self.feed.data.graph;
        let s = &self.kb;
        let mut side = column![
            title(l.tr("Knowledge"), 22),
            action(l.tr("+ Collection"), Kb(Select(None)))
        ]
        .spacing(14);
        let workspaces: HashMap<_, _> = d
            .workspaces
            .iter()
            .map(|w| (w.id, w.name.as_str()))
            .collect();
        for c in &d.knowledge_bases {
            let n = d.kb_counts.get(&c.id).copied().unwrap_or_default();
            let kind = if c.embedding == EmbeddingBackend::LocalOffline {
                l.tr("Offline")
            } else {
                "API"
            };
            let scope = c
                .workspace_id
                .and_then(|id| workspaces.get(&id).copied())
                .unwrap_or(l.tr("Global"));
            let active = Some(c.id) == s.editing;
            side = side.push(
                button(
                    column![
                        text(short(&c.name, 22))
                            .size(15)
                            .color(if active { ACCENT } else { TEXT }),
                        text(format!("{} · {kind} · {n}", short(scope, 14)))
                            .size(12)
                            .color(MUTED)
                    ]
                    .spacing(6),
                )
                .width(Fill)
                .padding(11)
                .style(move |_, state| btn(if active { RAISED } else { SIDE }, TEXT, state))
                .on_press(Kb(Select(Some(c.id)))),
            );
        }
        let mut projects = vec![Choice(None, l.tr("Global").into())];
        projects.extend(
            d.workspaces
                .iter()
                .map(|w| Choice(Some(w.id), short(&w.name, 28))),
        );
        let mut profiles = vec![Choice(None, l.tr("Offline").into())];
        profiles.extend(
            s.profiles
                .iter()
                .map(|p| Choice(Some(p.id), format!("{} · {}", p.vendor, short(&p.name, 20)))),
        );
        let mut settings = column![
            title(
                if s.editing.is_some() {
                    l.tr("Collection")
                } else {
                    l.tr("New collection")
                },
                18
            ),
            field(l.tr("Collection name"), &s.name, |v| Kb(Name(v))),
            field(l.tr("Description"), &s.description, |v| Kb(Description(v))),
            section(l.tr("Collection scope")),
            pick(projects, Some(s.workspace), "", |id| Kb(Workspace(id))),
            section(l.tr("Embeddings")),
            pick(profiles, Some(s.service), "", |v| Kb(Service(v)))
        ]
        .spacing(9);
        if s.service.is_some() {
            settings=settings.push(field(l.tr("Embedding model ID"),&s.model,|m|Kb(Model(m))))
            .push(note(l.tr("Indexing and search send text to this API and may incur charges. Changing the model reindexes all documents.")));
        } else {
            settings = settings.push(note(l.tr("Local index · No API key needed")));
        }
        let mut buttons = row![action(l.tr("Save"), Kb(Save))]
            .spacing(8)
            .align_y(Center);
        if s.editing.is_some() {
            buttons = buttons
                .push(link(l.tr("Reindex"), Kb(Reindex)))
                .push(danger(l.tr("Delete"), Kb(Delete)));
        }
        if s.confirm {
            settings = settings
                .push(note(l.tr("Delete this collection and all its documents?")))
                .push(row![
                    danger(l.tr("Delete"), Kb(Confirm)),
                    link(l.tr("Cancel"), Kb(Cancel))
                ]);
        } else {
            settings = settings.push(buttons.wrap())
        }
        let mut left = column![card(settings)].spacing(14);
        let mut right = column![].spacing(14);
        if s.message.is_some() {
            let save = column![
                title(l.tr("Save to KB"), 17),
                note(l.tr("Select or create a collection for this reply."))
            ]
            .spacing(10);
            let mut actions = row![link(l.tr("Cancel"), Kb(Dismiss))].spacing(6);
            if s.editing.is_some() {
                actions = actions.push(action(l.tr("Save reply"), Kb(SaveMessage)))
            }
            right = right.push(card(save.push(actions)));
        }
        if let Some(id) = s.editing {
            let mut docs = column![
                row![
                    title(l.tr("Documents"), 17),
                    horizontal_space(),
                    soft(l.tr("+ File"), Kb(File))
                ]
                .align_y(Center),
                note(l.tr("Text, Markdown, SRT, PDF, DOCX or source code"))
            ]
            .spacing(11);
            for doc in &s.docs {
                let n = doc.chunk_count;
                docs = docs.push(
                    row![
                        column![
                            text(short(&doc.title, 36)).size(14),
                            note(localized!(l, "Chunks · {n}", "Фрагментів · {n}"))
                        ]
                        .spacing(4)
                        .width(Fill),
                        danger(l.tr("Delete"), Kb(Remove(doc.id)))
                    ]
                    .align_y(Center),
                );
            }
            left = left.push(card(docs));
            let mut search = column![
                title(l.tr("Test search"), 17),
                field(l.tr("Search indexed documents…"), &s.query, |q| Kb(
                    Query(q)
                ))
            ]
            .spacing(10);
            if s.searching.is_some() {
                search = search.push(note(l.tr("Searching…")))
            } else if !s.query.is_empty() && s.hits.is_empty() {
                search = search.push(note(l.tr("No matches")))
            }
            for h in &s.hits {
                search = search
                    .push(
                        row![
                            text(format!(
                                "{} #{}",
                                short(&h.document_title, 24),
                                h.chunk_index + 1
                            ))
                            .size(14)
                            .color(ACCENT),
                            horizontal_space(),
                            badge(format!("RRF {:.4}", h.score), MANUAL)
                        ]
                        .align_y(Center),
                    )
                    .push(text(h.content.clone()).size(14));
            }
            right = right
                .push(card(search))
                .push(card(self.kb_links(id, false)));
        } else if s.message.is_none() {
            right=right.push(card(column![title(l.tr("Hybrid search"),17),note(l.tr("Save a collection, add files and connect agents to retrieve cited excerpts in chat."))].spacing(10)))
        }
        let mut main = column![].spacing(12);
        if s.busy {
            main = main.push(badge(l.tr("Updating index…"), ACCENT))
        }
        main = main.push(row![left.width(Fill), right.width(Fill)].spacing(16));
        row![
            container(scrollable(side.width(Fill)))
                .width(236)
                .height(Fill)
                .padding(16)
                .style(|_| surface(SIDE, 0.)),
            scrollable(container(main).padding(22).width(Fill).max_width(1150))
                .width(Fill)
                .height(Fill)
        ]
        .into()
    }
}
