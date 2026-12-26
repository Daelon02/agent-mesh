use super::*;
use crate::settings::{Input, Section};
use iced::widget::{column, Space};

mod access;
mod services;
const SECTIONS: [(Section, &str, Icon); 9] = [
    (Section::General, "General & Input", Icon::Settings),
    (Section::Appearance, "Appearance", Icon::Palette),
    (Section::Accounts, "Accounts & Models", Icon::Account),
    (Section::Api, "API Services", Icon::ApiKey),
    (Section::Routing, "Routing & Permissions", Icon::Routing),
    (Section::Agents, "Agents & Projects", Icon::Folder),
    (Section::Remote, "Remote Control", Icon::Remote),
    (Section::Storage, "Storage & Data", Icon::Database),
    (Section::Updates, "Updates", Icon::Down),
];

fn card<'a>(body: impl Into<Ui<'a>>) -> Ui<'a> {
    container(body)
        .padding(20)
        .width(Fill)
        .style(|_| panel(PANEL))
        .into()
}

fn path_field(label: &str, value: impl Into<String>) -> Ui<'static> {
    column![
        section(label),
        text(value.into())
            .size(14)
            .wrapping(text::Wrapping::WordOrGlyph)
    ]
    .spacing(5)
    .into()
}

fn choice(selected: bool, label: &str, input: Input) -> Ui<'static> {
    tab(label, Msg::Settings(input), selected)
}

fn preset_button(preset: ThemePreset, name: &str, selected: bool) -> Ui<'static> {
    let colors = palette(preset);
    let swatch = container(
        row![
            container(Space::new().width(8).height(27)).style(move |_| surface(colors.primary, 3.)),
            column![
                container(Space::new().width(28).height(4)).style(|_| surface(TEXT, 2.)),
                container(Space::new().width(19).height(3)).style(|_| surface(MUTED, 1.5))
            ]
            .spacing(5)
        ]
        .align_y(Center)
        .spacing(8),
    )
    .padding(10)
    .style(move |_| surface(colors.background, 8.));
    button(
        row![
            swatch,
            text(name.to_owned()).size(15),
            horizontal_space(),
            inbox::dot(if selected { colors.primary } else { LINE })
        ]
        .spacing(12)
        .align_y(Center),
    )
    .padding(12)
    .width(Fill)
    .style(move |_, status| button::Style {
        border: Border {
            radius: 10.into(),
            width: 1.,
            color: if selected { colors.primary } else { LINE },
        },
        ..btn(if selected { RAISED } else { SIDE }, TEXT, status)
    })
    .on_press(Msg::Settings(Input::Theme(preset)))
    .into()
}

impl App {
    pub(super) fn settings_view(&self) -> Ui<'_> {
        let lang = self.language();
        let active = self.settings.section;
        let mut menu =
            column![container(title(lang.tr("Settings"), 21)).padding([14, 9])].spacing(5);
        let mut heading = "";
        for (section, label, glyph) in SECTIONS {
            let label = if section == Section::Updates && self.updates.available() {
                lang.tr("Updates •")
            } else {
                lang.tr(label)
            };
            let selected = active == section;
            if selected {
                heading = label;
            }
            let tint = if selected {
                palette(self.settings.values.theme_preset).primary
            } else {
                MUTED
            };
            let entry = button(
                row![icon(glyph, tint), text(label).size(14)]
                    .spacing(9)
                    .align_y(Center),
            )
            .on_press(Msg::Settings(Input::Section(section)))
            .width(Fill)
            .padding([10, 9])
            .style(move |_, status| {
                btn(
                    if selected { RAISED } else { Color::TRANSPARENT },
                    if selected { TEXT } else { MUTED },
                    status,
                )
            });
            menu = menu.push(entry);
        }
        let nav = container(menu)
            .padding([12, 10])
            .width(210)
            .height(Fill)
            .style(|_| surface(SIDE, 0.));
        let body = match active {
            Section::General => self.general_preferences(),
            Section::Appearance => self.appearance_preferences(),
            Section::Accounts => self.account_preferences(),
            Section::Api => self.api_preferences(),
            Section::Routing => self.routing_preferences(),
            Section::Agents => self.agent_preferences(),
            Section::Remote => self.remote_preferences(),
            Section::Storage => self.storage_preferences(),
            Section::Updates => self.update_preferences(),
        };
        let mut head = row![title(heading, 24), horizontal_space()].align_y(Center);
        if self.settings.writing() {
            head = head.push(note(lang.tr("Saving…")));
        }
        let page = container(column![head, body].spacing(22))
            .max_width(720)
            .width(Fill);
        let content = scrollable(container(page).padding([32, 26]).center_x(Fill))
            .id(iced::widget::Id::new("settings-body"))
            .height(Fill);
        row![nav, container(content).width(Fill).height(Fill)]
            .height(Fill)
            .into()
    }

    fn general_preferences(&self) -> Ui<'_> {
        let lang = self.language();
        let language = card(
            row![
                title(lang.tr("Interface language"), 17),
                horizontal_space(),
                choice(
                    lang == UiLanguage::Ukrainian,
                    "Українська",
                    Input::Language(UiLanguage::Ukrainian)
                ),
                choice(
                    lang == UiLanguage::English,
                    "English",
                    Input::Language(UiLanguage::English)
                )
            ]
            .align_y(Center)
            .spacing(6),
        );
        let shortcut = self.settings.values.send_shortcut;
        let controls = row![
            choice(
                shortcut == SendShortcut::Enter,
                lang.tr("Enter sends"),
                Input::Shortcut(SendShortcut::Enter)
            ),
            choice(
                shortcut == SendShortcut::CtrlEnter,
                lang.tr("Ctrl+Enter sends"),
                Input::Shortcut(SendShortcut::CtrlEnter)
            )
        ]
        .spacing(6);
        let shortcuts = card(
            column![
                title(lang.tr("Send shortcut"), 17),
                note(lang.tr("Shift+Enter always starts a new line.")),
                controls
            ]
            .spacing(10),
        );
        let dirty = composer::prompt(&self.settings.instructions)
            != self.settings.values.global_instructions;
        let instructions = card(column![
            title(lang.tr("Global Instructions"), 17),
            note(lang.tr("These rules go to every agent before its own system prompt. Keep passwords and keys out of this field.")),
            text_editor(&self.settings.instructions)
                .placeholder(lang.tr("For example, use metric units and cite sources."))
                .on_action(|edit| Msg::Settings(Input::Instructions(edit)))
                .padding(14).size(15).height(206),
            row![note(if dirty { lang.tr("Unsaved changes") } else { lang.tr("Applies to new replies in every project") }),
                horizontal_space(), action(lang.tr("Save"), Msg::Settings(Input::SaveInstructions))].align_y(Center)
        ].spacing(14));
        let current = self.settings.values.compaction;
        let mut thresholds = row![].spacing(4);
        for (limit, label) in [
            (None, lang.tr("Off")),
            (Some(16000), "16k"),
            (Some(20000), "20k"),
            (Some(24000), "24k"),
            (Some(40000), "40k"),
        ] {
            thresholds = thresholds.push(choice(
                current.auto_compact_threshold == limit,
                label,
                Input::Compaction(CompactionSettings {
                    auto_compact_threshold: limit,
                    ..current
                }),
            ));
        }
        let turns = iced::widget::row([4, 6, 10].map(|n| {
            choice(
                current.keep_recent_turns == n,
                &n.to_string(),
                Input::Compaction(CompactionSettings {
                    keep_recent_turns: n,
                    ..current
                }),
            )
        }))
        .spacing(6);
        let budget=card(column![
            title(lang.tr("Auto-compact threshold"),17),thresholds,
            note(lang.tr("Summaries use the active model and may cost extra. Original messages stay on this device.")),
            title(lang.tr("Keep recent turns"),15),turns
        ].spacing(10));
        column![language, shortcuts, instructions, budget]
            .spacing(16)
            .into()
    }

    fn update_preferences(&self) -> Ui<'static> {
        use crate::updates::{Input as Update, State, CURRENT};
        let lang = self.language();
        let mode = self.settings.values.update_check;
        let mut status = column![title(format!("Agent Mesh  ·  v{CURRENT}"), 19)].spacing(12);
        match &self.updates {
            State::Idle => {}
            State::Checking => {
                return card(status.push(note(lang.tr("Checking GitHub Releases…"))))
            }
            State::Downloading(asset) => {
                return card(
                    status
                        .push(note(asset.name.clone()))
                        .push(note(lang.tr("Downloading and verifying…"))),
                )
            }
            State::Current => {
                status = status.push(text(lang.tr("You have the latest version.")).color(ACCENT))
            }
            State::Failed(msg) => status = status.push(text(lang.tr(msg)).color(RED)),
            State::Available(asset, issue) => {
                status = status
                    .push(text(lang.tr("Update available")).color(ACCENT))
                    .push(note(asset.name.clone()));
                if let Some(msg) = issue {
                    status = status.push(text(lang.tr(msg)).color(RED));
                }
                status = status.push(action(
                    lang.tr("Download installer"),
                    Msg::Update(Update::Download),
                ));
            }
            State::Saved(path) => {
                status = status.push(note(localized!(lang,
                    "SHA-256 verified. Close Agent Mesh and run the installer to finish updating.",
                    "SHA-256 перевірено. Закрийте Agent Mesh і запустіть інсталятор для завершення оновлення.")))
                    .push(text(path.display().to_string()).size(14).wrapping(text::Wrapping::WordOrGlyph))
                    .push(action(lang.tr("Open folder"), Msg::Update(Update::OpenFolder)));
            }
        }
        status = status.push(soft(
            lang.tr("Check for updates"),
            Msg::Update(Update::Check),
        ));
        let policy = column![
            title("GitHub Releases", 17),
            note(localized!(
                lang,
                "Check for stable releases. Downloads start only when you choose a folder.",
                "Перевірка стабільних версій. Завантаження почнеться лише після вибору папки."
            )),
            row![
                choice(
                    mode == UpdateCheck::Manual,
                    lang.tr("Only manually"),
                    Input::UpdateCheck(UpdateCheck::Manual)
                ),
                choice(
                    mode == UpdateCheck::OnStartup,
                    lang.tr("Check on startup"),
                    Input::UpdateCheck(UpdateCheck::OnStartup)
                )
            ]
            .spacing(6)
        ]
        .spacing(10);
        column![card(status), card(policy)].spacing(14).into()
    }

    fn appearance_preferences(&self) -> Ui<'static> {
        let lang = self.language();
        let active = self.settings.values.theme_preset;
        let size = self.settings.values.ui_font_scale;
        let preset = |p, label| preset_button(p, lang.tr(label), active == p);
        let scale = |value, label| choice(size == value, label, Input::Scale(value));
        column![
            card(
                column![
                    title(lang.tr("Theme"), 17),
                    row![
                        preset(ThemePreset::GraphiteTeal, "Graphite Teal"),
                        preset(ThemePreset::ObsidianAmber, "Obsidian Amber")
                    ]
                    .spacing(12),
                    row![
                        preset(ThemePreset::MinimalMono, "Minimal Mono"),
                        preset(ThemePreset::Nord, "Nord")
                    ]
                    .spacing(12)
                ]
                .spacing(14)
            ),
            card(
                column![
                    title(lang.tr("Interface size"), 17),
                    note(lang.tr("Scale text and controls together.")),
                    row![
                        scale(FontScale::Compact, lang.tr("Compact")),
                        scale(FontScale::Default, lang.tr("Default")),
                        scale(FontScale::Large, lang.tr("Large"))
                    ]
                    .spacing(6)
                ]
                .spacing(10)
            )
        ]
        .spacing(16)
        .into()
    }

    fn routing_preferences(&self) -> Ui<'_> {
        let lang = self.language();
        let mode = self.settings.values.default_edge_mode;
        let auto = matches!(mode, EdgeMode::Auto { .. });
        let hops = self.settings.hops.parse::<u8>().ok().filter(|n| *n > 0);
        let mut controls = column![
            title(lang.tr("Default delivery mode"), 17),
            note(lang.tr(
                "Applies to new connections on the graph. Existing routes keep their settings."
            )),
            row![
                choice(
                    mode == EdgeMode::Manual,
                    lang.tr("Manual"),
                    Input::Mode(EdgeMode::Manual)
                ),
                choice(
                    mode == EdgeMode::RequireApproval,
                    lang.tr("Require approval"),
                    Input::Mode(EdgeMode::RequireApproval)
                ),
                choice(
                    auto,
                    lang.tr("Auto"),
                    Input::Mode(EdgeMode::Auto {
                        max_hops: hops.unwrap_or(3)
                    })
                )
            ]
            .spacing(6)
        ]
        .spacing(14);
        if let EdgeMode::Auto { max_hops } = mode {
            controls = controls.push(section(lang.tr("Max hops"))).push(
                text_input("1–255", &self.settings.hops)
                    .width(100)
                    .padding(9)
                    .style(field_style)
                    .on_input(|v| Msg::Settings(Input::Hops(v))),
            );
            if hops.is_none() {
                controls = controls.push(
                    text(localized!(
                        lang,
                        "Enter 1–255. The saved limit is {max_hops}.",
                        "Введіть число від 1 до 255. Збережений ліміт — {max_hops}."
                    ))
                    .size(14)
                    .color(AMBER),
                );
            }
        }
        controls = controls.push(note(match mode {
            EdgeMode::Manual => {
                lang.tr("Use Forward to choose when to pass a reply to the next agent.")
            }
            EdgeMode::RequireApproval => {
                lang.tr("Each reply waits in Inbox until you approve or reject it.")
            }
            EdgeMode::Auto { .. } => {
                lang.tr("Replies pass automatically until the chain reaches the hop limit.")
            }
        }));
        card(controls)
    }

    fn agent_preferences(&self) -> Ui<'static> {
        let lang = self.language();
        let d = &self.feed.data;
        let mut grouped: HashMap<_, Vec<_>> = HashMap::new();
        for n in &d.graph.nodes {
            grouped
                .entry(n.agent.workspace_id)
                .or_default()
                .push(&n.agent);
        }
        let mut list = column![row![action(
            lang.tr("+ Project"),
            Msg::Open(Dialog::Project)
        )]]
        .spacing(14);
        if d.graph.workspaces.is_empty() {
            list = list.push(note(lang.tr("Create a project to add your first agent.")));
        }
        for ws in &d.graph.workspaces {
            let mut project = column![row![
                icon(Icon::Folder, ACCENT),
                container(title(short(&ws.name, 33), 17)).width(Fill),
                soft(lang.tr("+ Agent"), Msg::Settings(Input::NewAgent(ws.id))),
                link(
                    lang.tr("Edit"),
                    Msg::Open(Dialog::RenameGroup(ChatGroup::Project(ws.id)))
                ),
                danger(
                    lang.tr("Delete"),
                    Msg::Open(Dialog::Remove(Entity::Workspace(ws.id)))
                )
            ]
            .align_y(Center)
            .spacing(6)]
            .spacing(10);
            for agent in grouped.remove(&ws.id).unwrap_or_default() {
                project = project.push(iced::widget::rule::horizontal(1)).push(
                    row![
                        container(
                            column![
                                title(short(&agent.name, 32), 15),
                                note(agent_provider(agent))
                            ]
                            .spacing(4)
                        )
                        .width(Fill),
                        link(lang.tr("Edit"), Msg::Open(Dialog::Agent(Some(agent.id)))),
                        danger(
                            lang.tr("Delete"),
                            Msg::Open(Dialog::Remove(Entity::Agent(agent.id)))
                        )
                    ]
                    .spacing(6)
                    .align_y(Center),
                );
            }
            list = list.push(card(project));
        }
        list.into()
    }

    fn account_preferences(&self) -> Ui<'static> {
        let lang = self.language();
        let mut list = column![row![
            section(lang.tr("Agents")),
            horizontal_space(),
            soft(lang.tr("Refresh"), Msg::Settings(Input::Refresh))
        ]
        .align_y(Center)]
        .spacing(14);
        if self.feed.data.graph.nodes.is_empty() {
            list = list.push(card(
                column![
                    note(lang.tr("Connect an agent to access models and usage.")),
                    link(
                        lang.tr("Agents & Projects"),
                        Msg::Settings(Input::Section(Section::Agents))
                    )
                ]
                .spacing(8),
            ));
        }
        for node in &self.feed.data.graph.nodes {
            let a = &node.agent;
            let id = a.id;
            let channel = a.auth_mode.channel();
            let status = match &a.auth_mode {
                AuthMode::LocalDesktop { .. } | AuthMode::WebSubscription { .. } => self
                    .settings
                    .health
                    .get(&id)
                    .copied()
                    .map(|s| lang.tr(s))
                    .unwrap_or(lang.tr("Not checked")),
                AuthMode::ApiKey { .. } => lang.tr("API key"),
                AuthMode::Subscription { session } | AuthMode::OAuth { session, .. } => {
                    match session {
                        SessionState::Ready => lang.tr("Ready"),
                        SessionState::Disconnected => lang.tr("Disconnected"),
                        SessionState::Expired => lang.tr("Expired"),
                        SessionState::Faulted { .. } => lang.tr("Unavailable"),
                        SessionState::AwaitingManualLogin => lang.tr("Sign-in required"),
                    }
                }
            };
            let mut controls = row![
                soft(lang.tr("Health"), Msg::Run(Action::Health(id))),
                soft(lang.tr("Refresh Models"), Msg::Run(Action::Models(id)))
            ]
            .spacing(8)
            .align_y(Center);
            if let Some(login) = self.signing_in.get(&id) {
                controls = controls.push(note(login_status(lang, login.stage, a.provider_kind)));
                if login.stage == LoginStage::Browser {
                    controls = controls.push(link(lang.tr("Cancel"), Msg::CancelLogin(id)));
                }
            } else if matches!(
                channel,
                AuthChannel::OAuth | AuthChannel::Subscription | AuthChannel::WebSubscription
            ) {
                controls = controls.push(action(lang.tr("Login"), Msg::Run(Action::Login(id))));
                if channel != AuthChannel::WebSubscription {
                    controls = controls.push(link(lang.tr("Logout"), Msg::Run(Action::Logout(id))));
                }
            }
            let label = format!("{}  ·  {}", agent_provider(a), short(&a.name, 36));
            list = list.push(card(
                column![
                    row![
                        container(title(label, 16)).width(Fill),
                        badge(
                            status,
                            if status == lang.tr("Ready") {
                                ACCENT
                            } else {
                                MUTED
                            }
                        ),
                        danger(
                            lang.tr("Delete"),
                            Msg::Open(Dialog::Remove(Entity::Agent(id)))
                        )
                    ]
                    .spacing(8)
                    .align_y(Center),
                    controls
                ]
                .spacing(12),
            ));
        }
        list = list.push(section(lang.tr("Usage limits")));
        for (source, entry) in self.limits.sources() {
            let mut report = column![row![
                title(source.name(), 16),
                horizontal_space(),
                link(
                    lang.tr("Manage plan"),
                    Msg::Limits(crate::limits::Input::Plan(source))
                )
            ]
            .align_y(Center)]
            .spacing(8);
            if entry.loading() {
                report = report.push(note(lang.tr("Updating limits…")));
            }
            match &entry.result {
                Some(Ok(usage)) => report = report.push(limits::summary(lang, usage, source)),
                Some(Err(reason)) => report = report.push(note(lang.tr(reason))),
                None => {}
            }
            list = list.push(card(report));
        }
        let mut info = column![
            title(lang.tr("Connection diagnostics"), 17),
            path_field(lang.tr("OAuth configuration"), self.oauth_location())
        ]
        .spacing(12);
        for (kind, ready) in &self.diagnostics.connections {
            let status = match (kind, ready) {
                (ProviderKind::ChatGpt, true) => lang.tr("Configured"),
                (ProviderKind::ChatGpt, false) => lang.tr("Setup needed"),
                (_, true) => lang.tr("CLI installed"),
                (_, false) => lang.tr("Install on Login"),
            };
            info = info.push(row![
                text(provider(*kind)).size(14),
                horizontal_space(),
                badge(status, if *ready { ACCENT } else { AMBER })
            ]);
        }
        let chrome = self
            .diagnostics
            .chrome
            .as_ref()
            .map_or_else(|| lang.tr("Not found").into(), |p| p.display().to_string());
        list.push(card(info.push(path_field("Google Chrome",chrome))
            .push(note(lang.tr("Set AGENT_MESH_CHROME_PATH to override Chrome detection. AGENT_MESH_ANTIGRAVITY_URL sets the default local bridge."))))).into()
    }

    fn oauth_location(&self) -> String {
        if self.diagnostics.oauth_path.as_os_str().is_empty() {
            self.path.join("oauth_providers.json").display().to_string()
        } else {
            self.diagnostics.oauth_path.display().to_string()
        }
    }

    fn storage_preferences(&self) -> Ui<'static> {
        let lang = self.language();
        card(
            column![
                row![
                    title(lang.tr("Local files"), 17),
                    horizontal_space(),
                    action(
                        lang.tr("Open data folder"),
                        Msg::Settings(Input::OpenFolder)
                    )
                ]
                .align_y(Center),
                path_field(lang.tr("App data"), self.path.display().to_string()),
                path_field(
                    lang.tr("SQLite database"),
                    self.path.join("agent_mesh.db").display().to_string()
                ),
                path_field(lang.tr("OAuth configuration"), self.oauth_location()),
                path_field(
                    lang.tr("Chrome selectors"),
                    self.path
                        .join("chrome_selectors.json")
                        .display()
                        .to_string()
                ),
                path_field(
                    lang.tr("Logs"),
                    self.path.join("logs").display().to_string()
                )
            ]
            .spacing(18),
        )
    }
}
