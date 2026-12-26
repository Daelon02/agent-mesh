//! User preferences are independent of graph and chat snapshots.
use super::*;
use iced::widget::text_editor;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    General,
    Appearance,
    Accounts,
    Api,
    Routing,
    Agents,
    Remote,
    Storage,
    Updates,
}

#[derive(Clone)]
pub enum Input {
    Section(Section),
    Language(UiLanguage),
    UpdateCheck(UpdateCheck),
    Shortcut(SendShortcut),
    Compaction(CompactionSettings),
    Utility(Option<UtilityModelConfig>),
    Budget(usize, String),
    SaveBudget,
    Theme(ThemePreset),
    Scale(FontScale),
    Mode(EdgeMode),
    Hops(String),
    Instructions(text_editor::Action),
    SaveInstructions,
    Saved(Result<(), String>),
    NewAgent(WorkspaceId),
    Environment(Result<Arc<Diagnostics>, String>),
    Refresh,
    OpenFolder,
    FolderOpened(Result<(), String>),
}

#[derive(Default)]
pub struct State {
    pub section: Section,
    pub budget: [String; 3],
    pub values: AppSettings,
    pub instructions: text_editor::Content,
    pub hops: String,
    pub health: HashMap<AgentId, &'static str>,
    persisted: AppSettings,
    saving: Option<Arc<AppSettings>>,
}

impl State {
    pub fn new(values: AppSettings) -> Self {
        let mut instructions = text_editor::Content::new();
        if !values.global_instructions.is_empty() {
            instructions.perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                Arc::new(values.global_instructions.clone()),
            )));
        }
        let hops = match values.default_edge_mode {
            EdgeMode::Auto { max_hops } => max_hops,
            _ => 3,
        };
        Self {
            budget: format_budget(&values.api_budget),
            instructions,
            hops: hops.to_string(),
            persisted: values.clone(),
            values,
            ..Self::default()
        }
    }

    pub fn scale(&self) -> f64 {
        match self.values.ui_font_scale {
            FontScale::Compact => 0.92,
            FontScale::Default => 1.0,
            FontScale::Large => 1.1,
        }
    }

    pub fn writing(&self) -> bool {
        self.saving.is_some()
    }
}

impl App {
    pub fn settings_diagnostics(&self) -> Task<Msg> {
        let path = self.path.clone();
        Task::perform(
            async move { data::diagnostics(path).await.map(Arc::new).map_err(error) },
            |r| Msg::Settings(Input::Environment(r)),
        )
    }

    // Only one write at a time. A newer choice supersedes queued intermediate values.
    pub(super) fn persist_settings(&mut self) -> Task<Msg> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.settings.writing() || self.settings.persisted == self.settings.values {
            return Task::none();
        }
        let snapshot = Arc::new(self.settings.values.clone());
        self.settings.saving = Some(Arc::clone(&snapshot));
        Task::perform(
            async move { engine.save_settings(&snapshot).await.map_err(error) },
            |r| Msg::Settings(Input::Saved(r)),
        )
    }

    pub fn settings_update(&mut self, input: Input) -> Task<Msg> {
        match input {
            Input::Section(section) => {
                self.settings.section = section;
                if section == Section::Api {
                    return self.api_update(api::Input::Load);
                }
                return iced::widget::operation::snap_to(
                    iced::widget::Id::new("settings-body"),
                    iced::widget::scrollable::RelativeOffset::START,
                );
            }
            Input::Utility(model) => self.settings.values.utility_model = model,
            Input::Budget(i, value) => {
                if let Some(field) = self.settings.budget.get_mut(i) {
                    *field = value;
                }
                return Task::none();
            }
            Input::SaveBudget => {
                let mut values = self.settings.values.clone();
                let parse = || -> AppResult<ApiBudgetSettings> {
                    let [warn, day, chat] = &self.settings.budget;
                    Ok(ApiBudgetSettings {
                        daily_warn_cents: cents(warn)?,
                        daily_limit_cents: cents(day)?,
                        chat_limit_cents: cents(chat)?,
                    })
                };
                if let Err(e) = parse().and_then(|b| {
                    values.api_budget = b;
                    values.validate()
                }) {
                    self.notice = Some((error(e), true));
                    return Task::none();
                }
                self.settings.budget = format_budget(&values.api_budget);
                self.settings.values = values;
                self.notice = None;
            }
            Input::Compaction(settings) => self.settings.values.compaction = settings,
            Input::UpdateCheck(check) => self.settings.values.update_check = check,
            Input::Language(value) => self.settings.values.ui_language = value,
            Input::Shortcut(value) => self.settings.values.send_shortcut = value,
            Input::Scale(value) => self.settings.values.ui_font_scale = value,
            Input::Theme(value) => self.settings.values.theme_preset = value,
            Input::Instructions(edit) => {
                self.settings.instructions.perform(edit);
                return Task::none();
            }
            Input::SaveInstructions => {
                let mut values = self.settings.values.clone();
                values.global_instructions = composer::prompt(&self.settings.instructions);
                if let Err(e) = values.validate() {
                    self.notice = Some((error(e), true));
                    return Task::none();
                }
                self.notice = None;
                self.settings.values = values;
            }
            Input::Hops(text) => {
                self.settings.hops = text;
                if let Ok(max_hops @ 1..=255) = self.settings.hops.parse::<u8>() {
                    return self.settings_update(Input::Mode(EdgeMode::Auto { max_hops }));
                }
                return Task::none();
            }
            Input::Mode(mode) => {
                if let EdgeMode::Auto { max_hops } = mode {
                    self.settings.hops = max_hops.to_string();
                }
                self.settings.values.default_edge_mode = mode;
                self.graph.set_default(mode);
            }
            Input::Saved(result) => {
                let Some(written) = self.settings.saving.take() else {
                    return Task::none();
                };
                match result {
                    Ok(()) => {
                        let rules_changed = self.settings.persisted.global_instructions
                            != written.global_instructions;
                        self.settings.persisted = Arc::unwrap_or_clone(written);
                        if rules_changed {
                            return Task::batch([self.reload(), self.persist_settings()]);
                        }
                    }
                    Err(e) => {
                        if self.settings.values.remote_control
                            != self.settings.persisted.remote_control
                        {
                            self.remote.handle = None;
                            self.remote.qr = None;
                        }
                        self.settings.values = self.settings.persisted.clone();
                        self.settings.budget = format_budget(&self.settings.values.api_budget);
                        self.graph
                            .set_default(self.settings.values.default_edge_mode);
                        self.notice = Some((e, true));
                        return Task::none();
                    }
                }
            }
            Input::NewAgent(project) => {
                let mut form = Form::new(Dialog::Agent(None), &self.feed.data);
                form.project = Some(project);
                self.form = Some(form);
                self.notice = None;
                return Task::none();
            }
            Input::Refresh => {
                return Task::batch([self.settings_diagnostics(), self.refresh_limits(None)])
            }
            Input::Environment(r) => {
                match r {
                    Ok(info) => self.diagnostics = info,
                    Err(e) => self.notice = Some((e, true)),
                }
                return Task::none();
            }
            Input::OpenFolder => {
                let path = self.path.clone();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || open_folder(path))
                            .await
                            .map_err(|_| AppError::Cancelled)
                            .and_then(|r| r)
                            .map_err(error)
                    },
                    |r| Msg::Settings(Input::FolderOpened(r)),
                );
            }
            Input::FolderOpened(r) => {
                if let Err(e) = r {
                    self.notice = Some((e, true));
                }
                return Task::none();
            }
        }
        self.persist_settings()
    }
}

pub(super) fn open_folder(path: PathBuf) -> AppResult<()> {
    let folder = std::path::absolute(path)?;
    if !folder.is_dir() {
        return Err(AppError::NotFound("Data folder".into()));
    }
    #[cfg(target_os = "windows")]
    let program = "explorer.exe";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let program = "xdg-open";
    let result = std::process::Command::new(program).arg(folder).status()?;
    if !cfg!(windows) && !result.success() {
        return Err(AppError::Validation(
            "Could not open the data folder.".into(),
        ));
    }
    Ok(())
}

fn format_budget(v: &ApiBudgetSettings) -> [String; 3] {
    [v.daily_warn_cents, v.daily_limit_cents, v.chat_limit_cents]
        .map(|c| c.map_or_else(String::new, |c| format!("{}.{:02}", c / 100, c % 100)))
}
pub(crate) fn cents(s: &str) -> AppResult<Option<u32>> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let invalid =
        || AppError::Validation("Enter a USD amount with up to two decimal places".into());
    let (dollars, part) = s.split_once(['.', ',']).unwrap_or((s, ""));
    if part.len() > 2
        || (dollars.is_empty() && part.is_empty())
        || !dollars
            .bytes()
            .chain(part.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    format!("{dollars}{part:0<2}")
        .parse()
        .map(Some)
        .map_err(|_| invalid())
}
