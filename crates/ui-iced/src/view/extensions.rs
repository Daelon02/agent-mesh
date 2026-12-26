use super::*;
use crate::plugins::{Input as I, Section, SelectionItem as Item};
use iced::widget::column;
use orchestrator::PluginChange as Change;
use uuid::Uuid;

fn tool_check(
    theme: &Theme,
    status: iced::widget::checkbox::Status,
) -> iced::widget::checkbox::Style {
    let mut style = iced::widget::checkbox::primary(theme, status);
    style.icon_color = theme.palette().primary;
    style.background = RAISED.into();
    style.border.color = if matches!(status, iced::widget::checkbox::Status::Hovered { .. }) {
        theme.palette().primary
    } else {
        MUTED
    };
    style
}

fn msg(i: I) -> Msg {
    Msg::Plugin(i)
}
fn select(item: Item) -> Msg {
    msg(I::Select(Some(item)))
}
fn change(c: Change) -> Msg {
    msg(I::Change(c))
}
fn custom() -> Msg {
    select(Item::Server(McpServerConfig {
        id: McpServerId(Uuid::now_v7()),
        name: String::new(),
        description: String::new(),
        transport: McpTransport::Http {
            url: String::new(),
            auth_secret_key: None,
        },
    }))
}
pub fn steps(lang: UiLanguage, list: &[(String, bool)]) -> impl Iterator<Item = Ui<'static>> + '_ {
    list.iter().map(move |(name, success)| {
        let (symbol, color) = if *success {
            (Icon::Check, ACCENT)
        } else {
            (Icon::Close, RED)
        };
        row![
            note(format!("{} · {}", lang.tr("Tool"), name)),
            icon(symbol, color)
        ]
        .spacing(6)
        .align_y(Center)
        .into()
    })
}
fn card(
    name: &str,
    detail: &str,
    status: &str,
    color: Color,
    target: Msg,
    installed: bool,
) -> Ui<'static> {
    let badge = container(icon(
        if installed {
            Icon::Check
        } else {
            Icon::Plugins
        },
        color,
    ))
    .center(32)
    .style(|_| surface(LINE, 9.));
    let header = row![
        badge,
        container(title(short(name, 35), 15)).width(Fill),
        icon(if installed { Icon::Right } else { Icon::Plus }, color)
    ]
    .spacing(10)
    .align_y(Center);
    let body = column![
        header,
        note(short(
            &detail.split_whitespace().collect::<Vec<_>>().join(" "),
            95
        )),
        text(short(status, 55)).size(12).color(color)
    ]
    .spacing(11)
    .width(Fill);
    button(body)
        .width(Fill)
        .on_press(target)
        .padding(16)
        .style(|_, s| {
            let mut style = btn(PANEL, TEXT, s);
            style.border = Border {
                radius: 12.into(),
                width: 1.,
                color: LINE,
            };
            style
        })
        .into()
}
fn transport(c: &McpServerConfig) -> &'static str {
    match c.transport {
        McpTransport::Http { .. } => "HTTP",
        McpTransport::Stdio { .. } => "Stdio",
    }
}
impl App {
    pub(super) fn plugin_pill(&self, a: AgentId, m: Option<&ModelId>) -> Ui<'static> {
        let active = self.plugins.active(a, m);
        let tip = if active.is_empty() {
            self.language().tr("Plugins & MCP").into()
        } else {
            short(&active.join(" · "), 80)
        };
        rail::tip(
            button(text(format!("MCP · {}", active.len())).size(12))
                .padding([6, 8])
                .style(|_, s| btn(RAISED, TEXT, s))
                .on_press(msg(I::Focus(a, m.cloned())))
                .into(),
            &tip,
        )
    }
    pub(super) fn plugins_view(&self) -> Ui<'static> {
        let l = self.language();
        let s = &self.plugins;
        let c = &s.catalog;
        let add = select(Item::Github(MarketplaceFormat::ClaudeCode));
        let search = text_input(l.tr("Search plugins and skills"), &s.query)
            .on_input(|q| msg(I::Search(q)))
            .style(field_style)
            .padding(9)
            .size(14);
        let search = if s.section == Section::Registry {
            search.on_submit(msg(I::Refresh))
        } else {
            search
        };
        let header = row![
            title(l.tr("Plugins"), 24),
            search,
            soft(l.tr("Refresh"), msg(I::Refresh)),
            action(l.tr("+ Add"), msg(I::Add))
        ]
        .align_y(Center)
        .spacing(12);
        let mut body = column![header].spacing(16);
        if s.adding {
            body = body.push(
                row![
                    soft(l.tr("Custom MCP"), custom()),
                    soft(l.tr("Add GitHub Marketplace"), add.clone()),
                    soft(l.tr("Import Local Claude/Codex/Antigravity"), msg(I::Local))
                ]
                .spacing(6)
                .wrap(),
            )
        }
        let section = |name: &str, k| tab(l.tr(name), msg(I::Section(k)), s.section == k);
        body = body.push(
            row![
                section("Plugins", Section::Plugins),
                section("Skills", Section::Skills),
                section("MCP Registry", Section::Registry)
            ]
            .spacing(5),
        );
        if let Some((a, _)) = s.focus {
            body = body.push(
                row![
                    title(self.feed.data.name(l, a), 15),
                    link(l.tr("Show all"), Msg::Plugin(I::ClearFocus))
                ]
                .align_y(Center)
                .spacing(10),
            )
        }
        if s.busy {
            body = body.push(note(l.tr("Loading…")))
        }
        if let Some(f) = s.feedback {
            body = body.push(text(l.tr(f)).size(14).color(AMBER))
        }
        let source = |k: &SkillRecord| {
            if k.source == "local" {
                l.tr("Local").to_owned()
            } else {
                k.source.clone()
            }
        };
        let q = s.query.trim().to_lowercase();
        let matches = |name: &str, d: &str| {
            q.is_empty() || name.to_lowercase().contains(&q) || d.to_lowercase().contains(&q)
        };
        let mut cards = vec![];
        let mut list = column![].spacing(12).width(Fill);
        match s.section {
            Section::Plugins => {
                let installed_ids: HashSet<_> = c.servers.iter().map(|x| x.id).collect();
                let saved: HashSet<_> = c.servers.iter().map(|x| (&x.name, &x.transport)).collect();
                let active_ids: HashSet<_> = c
                    .bindings
                    .iter()
                    .filter(|b| {
                        s.focus.as_ref().is_some_and(|(a, m)| {
                            b.agent_id == *a && (b.model.is_none() || b.model == *m)
                        })
                    })
                    .map(|b| b.server_id)
                    .collect();
                for cfg in s
                    .candidates
                    .servers
                    .iter()
                    .filter(|v| !installed_ids.contains(&v.id))
                    .chain(&c.servers)
                    .filter(|cfg| matches(&cfg.name, &cfg.description))
                {
                    let installed = installed_ids.contains(&cfg.id);
                    if (!installed && saved.contains(&(&cfg.name, &cfg.transport)))
                        || (s.focus.is_some() && !active_ids.contains(&cfg.id))
                    {
                        continue;
                    }
                    let status = if let Some(tools) = c.tools.get(&cfg.id) {
                        localized!(
                            l,
                            "Connected · {} tools",
                            "Підключено · інструментів {}",
                            tools.len()
                        )
                    } else {
                        format!(
                            "{} · {}",
                            transport(cfg),
                            l.tr(if installed { "Installed" } else { "Set up" })
                        )
                    };
                    cards.push(card(
                        &cfg.name,
                        if cfg.description.is_empty() {
                            l.tr("MCP server")
                        } else {
                            &cfg.description
                        },
                        &status,
                        if installed { ACCENT } else { MANUAL },
                        select(Item::Server(cfg.clone())),
                        installed,
                    ))
                }
                if s.focus.is_none() {
                    for p in s
                        .plugins
                        .iter()
                        .filter(|p| matches(&p.name, &p.description))
                    {
                        cards.push(card(
                            &p.name,
                            &p.description,
                            &p.repo,
                            MANUAL,
                            msg(I::Fetch(p.clone())),
                            false,
                        ))
                    }
                    if q.is_empty() {
                        cards.push(card(
                            l.tr("Custom MCP"),
                            l.tr("Connect a trusted local command or HTTP server."),
                            "Stdio   /   HTTP",
                            MANUAL,
                            custom(),
                            false,
                        ));
                        cards.push(card(
                            l.tr("Add GitHub Marketplace"),
                            l.tr("Browse public Claude Code and Codex plugins."),
                            "GitHub",
                            AMBER,
                            add,
                            false,
                        ));
                    }
                }
            }
            Section::Skills => {
                let installed_ids: HashSet<_> = c.skills.iter().map(|x| x.id).collect();
                let saved: HashSet<_> = c.skills.iter().map(|x| (&x.name, &x.source)).collect();
                let active_ids: HashSet<_> = c
                    .skill_bindings
                    .iter()
                    .filter(|b| {
                        s.focus.as_ref().is_some_and(|(a, m)| {
                            b.agent_id == *a && (b.model.is_none() || b.model == *m)
                        })
                    })
                    .map(|b| b.skill_id)
                    .collect();
                for k in s
                    .candidates
                    .skills
                    .iter()
                    .filter(|v| !installed_ids.contains(&v.id))
                    .chain(&c.skills)
                    .filter(|k| matches(&k.name, &k.description))
                {
                    let installed = installed_ids.contains(&k.id);
                    if (!installed && saved.contains(&(&k.name, &k.source)))
                        || (s.focus.is_some() && !active_ids.contains(&k.id))
                    {
                        continue;
                    }
                    cards.push(card(
                        &k.name,
                        &k.description,
                        &source(k),
                        if installed { ACCENT } else { MANUAL },
                        select(Item::Skill(k.clone())),
                        installed,
                    ))
                }
                if q.is_empty() && s.focus.is_none() {
                    cards.push(card(
                        l.tr("Import local skills"),
                        l.tr("Review available skills before adding them."),
                        "SKILL.md",
                        AMBER,
                        msg(I::Local),
                        false,
                    ))
                }
            }
            Section::Registry => {
                list = list.push(note(l.tr("Public MCP Registry · Press Enter to search")));
                for p in &s.page.servers {
                    cards.push(card(
                        &p.name,
                        &p.description,
                        &format!(
                            "{}   ·   {} HTTP   /   {} {}",
                            p.version,
                            p.remotes.len(),
                            p.packages.len(),
                            l.tr("packages")
                        ),
                        MANUAL,
                        msg(I::Latest(p.name.clone())),
                        false,
                    ))
                }
            }
        }
        if cards.is_empty() && !s.busy {
            list = list.push(note(l.tr("No matches")))
        }
        let mut it = cards.into_iter();
        while let Some(a) = it.next() {
            let b = it.next().unwrap_or_else(|| horizontal_space().into());
            list = list.push(row![a, b].spacing(12).width(Fill))
        }
        if s.section == Section::Registry && s.page.next_cursor.is_some() {
            list = list.push(soft(l.tr("Load more"), msg(I::More)))
        }
        if s.section == Section::Plugins && !c.sources.is_empty() {
            list = list.push(title(l.tr("Marketplaces"), 16));
            for src in &c.sources {
                list = list.push(
                    row![
                        note(&src.owner_repo),
                        horizontal_space(),
                        danger(l.tr("Remove"), change(Change::DeleteMarketplace(src.id)))
                    ]
                    .align_y(Center),
                )
            }
        }
        let center = container(body.push(
            scrollable(container(list).padding(iced::Padding::default().right(10))).height(Fill),
        ))
        .width(Fill)
        .height(Fill)
        .padding(22);
        let right = container(
            scrollable(
                container(self.plugin_settings()).padding(iced::Padding::default().right(10)),
            )
            .height(Fill),
        )
        .padding(18)
        .width(336)
        .height(Fill)
        .style(|_| surface(SIDE, 0.));
        row![center, right].height(Fill).into()
    }

    fn plugin_settings(&self) -> Ui<'static> {
        let s = &self.plugins;
        let c = &s.catalog;
        let l = self.language();
        let close = icon_button(Icon::Close, l.tr("Close"), msg(I::Select(None)));
        let heading =
            |label: &str| row![title(label, 17), horizontal_space(), close].align_y(Center);
        let mut body = column![].spacing(11).width(Fill);
        match &s.selected {
            None => {
                body=body
                    .push(title(l.tr("Plugins & MCP"),18))
                    .push(note(l.tr("Select a card to configure access for agents and models.")))
                    .push(iced::widget::rule::horizontal(1))
                    .push(title(l.tr("Local import"),15))
                    .push(note(l.tr("Review available servers and skills. Credentials must be entered separately.")))
                    .push(soft(l.tr("Import Local Claude/Codex/Antigravity"),msg(I::Local)))
                    .push(note(l.tr("Only run servers and enable skills you trust.")));
            }
            Some(Item::Github(format)) => {
                let mode = |label, k| tab(label, select(Item::Github(k)), *format == k);
                body = body
                    .push(heading("GitHub"))
                    .push(
                        row![
                            mode("Claude Code", MarketplaceFormat::ClaudeCode),
                            mode("Codex", MarketplaceFormat::Codex)
                        ]
                        .spacing(4),
                    )
                    .push(field("owner/repo", &s.repo, |v| msg(I::Repo(v))))
                    .push(action(l.tr("Add GitHub Marketplace"), msg(I::Connect)));
            }
            Some(Item::Skill(k)) => {
                body = body
                    .push(heading(l.tr("Skill")))
                    .push(title(&k.name, 16))
                    .push(note(if k.source == "local" {
                        l.tr("Local")
                    } else {
                        &k.source
                    }))
                    .push(note(&k.description));
                if c.skills.iter().any(|x| x.id == k.id) {
                    body = body
                        .push(self.bindings(None, Some(k.id)))
                        .push(danger(l.tr("Remove"), change(Change::DeleteSkill(k.id))))
                } else {
                    body = body.push(action(
                        l.tr("Install skill"),
                        change(Change::Skill(k.clone())),
                    ))
                }
                body = body.push(text(k.body.clone()).size(13));
            }
            Some(Item::Server(cfg)) => {
                let http = matches!(cfg.transport, McpTransport::Http { .. });
                body = body
                    .push(heading(l.tr("MCP server")))
                    .push(field(l.tr("Name"), &cfg.name, |v| msg(I::Name(v))))
                    .push(
                        row![
                            tab("Stdio", msg(I::Transport(false)), !http),
                            tab("HTTP", msg(I::Transport(true)), http)
                        ]
                        .spacing(4),
                    );
                match &cfg.transport {
                    McpTransport::Http {
                        url,
                        auth_secret_key,
                    } => {
                        body = body
                            .push(field("https://", url, |v| msg(I::Address(v))))
                            .push(tab("Bearer", msg(I::Bearer), auth_secret_key.is_some()))
                    }
                    McpTransport::Stdio { command, .. } => {
                        body = body
                            .push(field(l.tr("Command"), command, |v| msg(I::Address(v))))
                            .push(note(l.tr("Arguments · JSON array")))
                            .push(field("[]", &s.args, |v| msg(I::Args(v))))
                            .push(note(l.tr("Environment names · comma separated")))
                            .push(field("API_KEY", &s.env, |v| msg(I::Env(v))))
                            .push(
                                text(
                                    l.tr("Testing or enabling runs this command on your computer."),
                                )
                                .size(13)
                                .color(AMBER),
                            )
                    }
                }
                let config = s.config().ok();
                let installed = c.servers.iter().find(|x| x.id == cfg.id);
                let replaced = installed
                    .zip(config.as_ref())
                    .is_some_and(|(old, new)| old.transport != new.transport);
                if replaced {
                    body = body.push(
                        text(l.tr(
                            "Changing the transport clears saved credentials and agent access.",
                        ))
                        .size(13)
                        .color(AMBER),
                    );
                }
                if let Some(server) = &config {
                    for (label, key) in orchestrator::secret_fields(server) {
                        let state = if !replaced && c.configured.contains(&key) {
                            "Configured"
                        } else {
                            "Not set"
                        };
                        let val = s.secrets.get(&key).map(String::as_str).unwrap_or_default();
                        body = body.push(note(format!("{label} · {}", l.tr(state)))).push(
                            text_input(l.tr("Save in OS keyring"), val)
                                .secure(true)
                                .style(field_style)
                                .padding(8)
                                .size(14)
                                .on_input(move |v| msg(I::Secret(key.clone(), v))),
                        );
                    }
                }
                body = body.push(action(l.tr("Save"), msg(I::Save)));
                if installed.is_some() && installed == config.as_ref() && s.secrets.is_empty() {
                    body = body.push(soft(l.tr("Test & Discover Tools"), msg(I::Test)));
                    if let Some(tools) = c.tools.get(&cfg.id) {
                        body = body.push(
                            text(localized!(
                                l,
                                "Connected · {} tools",
                                "Підключено · інструментів {}",
                                tools.len()
                            ))
                            .size(13)
                            .color(ACCENT),
                        );
                        for t in tools {
                            body = body.push(note(short(&t.name, 40)))
                        }
                    }
                    body = body.push(self.bindings(Some(cfg.id), None));
                }
                if installed.is_some() {
                    body = body.push(danger(l.tr("Remove"), change(Change::DeleteServer(cfg.id))))
                }
            }
        }
        body.into()
    }

    fn bindings(&self, server: Option<McpServerId>, skill: Option<SkillId>) -> Ui<'static> {
        let l = self.language();
        let s = &self.plugins;
        let c = &s.catalog;
        let data = &self.feed.data;
        let mut list = column![
            iced::widget::rule::horizontal(1),
            title(l.tr("Enabled for Agents / Models"), 15)
        ]
        .spacing(10);
        for node in &data.graph.nodes {
            let a = &node.agent;
            let id = a.id;
            let mb = c
                .bindings
                .iter()
                .find(|b| Some(b.server_id) == server && b.agent_id == id);
            let sb = c
                .skill_bindings
                .iter()
                .find(|b| Some(b.skill_id) == skill && b.agent_id == id);
            let enabled = mb.is_some() || sb.is_some();
            let model = mb
                .and_then(|b| b.model.clone())
                .or_else(|| sb.and_then(|b| b.model.clone()));
            let policy = mb.map(|b| b.policy).unwrap_or_default();
            let allowed = mb.and_then(|b| b.allowed_tools.clone());
            let bind = move |model, policy| match (server, skill) {
                (Some(server_id), _) => change(Change::Bind(AgentMcpBinding {
                    allowed_tools: allowed.clone(),
                    agent_id: id,
                    server_id,
                    model,
                    policy,
                })),
                (_, Some(skill_id)) => change(Change::SkillBind(AgentSkillBinding {
                    agent_id: id,
                    skill_id,
                    model,
                })),
                _ => msg(I::Load),
            };
            let toggle = if let Some(b) = mb {
                change(Change::Unbind(id, b.server_id))
            } else if let Some(b) = sb {
                change(Change::SkillUnbind(id, b.skill_id))
            } else {
                bind(
                    s.focus
                        .as_ref()
                        .filter(|(agent, _)| id == *agent)
                        .and_then(|(_, m)| m.clone()),
                    policy,
                )
            };
            let check = container(if enabled {
                icon(Icon::Check, ACCENT)
            } else {
                iced::widget::Space::new().width(18).height(18).into()
            })
            .center(21)
            .style(|_| panel(BG));
            let name = row![
                check,
                title(short(&a.name, 18), 14),
                horizontal_space(),
                note(provider(a.provider_kind))
            ]
            .spacing(8)
            .align_y(Center);
            list = list.push(
                button(name)
                    .width(Fill)
                    .style(|_, st| btn(PANEL, TEXT, st))
                    .padding(8)
                    .on_press(toggle),
            );
            if enabled {
                if let Some((binding, tools)) = mb
                    .and_then(|b| c.tools.get(&b.server_id).map(|tools| (b, tools)))
                    .filter(|(_, t)| !t.is_empty())
                {
                    use iced::widget::checkbox;
                    let names = Arc::new(tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
                    let all = binding.allowed_tools.is_none();
                    let selected = binding.allowed_tools.as_ref().map(|names| {
                        names
                            .iter()
                            .map(String::as_str)
                            .collect::<std::collections::HashSet<_>>()
                    });
                    let enabled = |name: &String| {
                        selected
                            .as_ref()
                            .is_none_or(|set| set.contains(name.as_str()))
                    };
                    let n = names.iter().filter(|t| enabled(t)).count();
                    let m = names.len();
                    let current = binding.clone();
                    list = list.push(
                        row![
                            checkbox(all)
                                .style(tool_check)
                                .label(l.tr("All tools"))
                                .on_toggle(move |on| {
                                    let mut b = current.clone();
                                    b.allowed_tools = (!on).then(Vec::new);
                                    change(Change::Bind(b))
                                }),
                            horizontal_space(),
                            note(localized!(l, "{n} / {m} tools", "Інструменти {n} / {m}"))
                        ]
                        .align_y(Center),
                    );
                    let binding = Arc::new(binding.clone());
                    for name in names.iter() {
                        let checked = enabled(name);
                        let name = name.clone();
                        let original = binding.clone();
                        let names = names.clone();
                        let toggle = checkbox(checked)
                            .style(tool_check)
                            .label(name.clone())
                            .size(15)
                            .text_size(13)
                            .on_toggle(move |on| {
                                let mut b = (*original).clone();
                                let allowed = b
                                    .allowed_tools
                                    .get_or_insert_with(|| names.as_ref().clone());
                                allowed.retain(|t| *t != name);
                                if on {
                                    allowed.push(name.clone());
                                }
                                allowed.sort();
                                change(Change::Bind(b))
                            });
                        list = list.push(container(toggle).padding(iced::Padding::ZERO.left(16)));
                    }
                }
                if server.is_some() {
                    let opt =
                        |label: &str, p| tab(l.tr(label), bind(model.clone(), p), policy == p);
                    list = list.push(
                        row![
                            opt("Ask in Inbox", McpApprovalPolicy::AskInInbox),
                            opt("Auto", McpApprovalPolicy::Auto)
                        ]
                        .spacing(3),
                    )
                }
                if let Some(models) = s.models.get(&id).or_else(|| data.models.get(&id)) {
                    let mut options = vec![Choice(None, l.tr("All models").into())];
                    options.extend(
                        models
                            .iter()
                            .map(|m| Choice(Some(m.model_id.clone()), short(&m.display_name, 28))),
                    );
                    if let Some(m) = &model {
                        if !options.iter().any(|x| x.0 == model) {
                            options.push(Choice(model.clone(), short(&m.0, 28)))
                        }
                    }
                    list = list.push(pick(options, Some(model), "", move |m| bind(m, policy)));
                } else {
                    list = list.push(soft(
                        model.map_or_else(|| l.tr("All models").to_owned(), |m| m.0),
                        msg(I::Models(id)),
                    ));
                }
            }
        }
        list.into()
    }
}
