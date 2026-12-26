use core_domain::*;

#[derive(Default, Clone, Copy, Eq, PartialEq)]
pub enum Kind {
    #[default]
    Off,
    Json,
    Sections,
    Contains,
    Command,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Json => "JSON",
            Self::Sections => "Sections",
            Self::Contains => "Contains",
            Self::Command => "Command",
        }
    }
    pub fn of(gate: Option<&VerificationGateConfig>) -> Self {
        match gate.map(|g| &g.rule) {
            None => Self::Off,
            Some(VerificationRule::JsonObject) => Self::Json,
            Some(VerificationRule::RequiredSections(_)) => Self::Sections,
            Some(VerificationRule::ContainsAll(_)) => Self::Contains,
            Some(VerificationRule::Command { .. }) => Self::Command,
        }
    }
}
#[derive(Clone)]
pub enum Input {
    Mode(Kind),
    Retries(u8),
    Markers(String),
    Program(String),
    Args(String),
    Directory(String),
    Approval(GateApprovalPolicy),
}
#[derive(Default)]
pub struct Editor {
    pub kind: Kind,
    pub retries: u8,
    pub markers: String,
    pub program: String,
    pub args: String,
    pub directory: String,
    pub approval: GateApprovalPolicy,
}
impl Editor {
    pub fn from_config(gate: Option<&VerificationGateConfig>) -> Self {
        let mut e = Self {
            kind: Kind::of(gate),
            ..Default::default()
        };
        if let Some(gate) = gate {
            e.retries = gate.max_retries;
            match &gate.rule {
                VerificationRule::JsonObject => {}
                VerificationRule::RequiredSections(v) | VerificationRule::ContainsAll(v) => {
                    e.markers = serde_json::to_string(v).unwrap_or_default()
                }
                VerificationRule::Command {
                    program,
                    args,
                    working_dir,
                    approval,
                } => {
                    e.program.clone_from(program);
                    e.args = serde_json::to_string(args).unwrap_or_default();
                    e.directory.clone_from(working_dir);
                    e.approval = *approval;
                }
            }
        }
        e
    }
    pub fn update(&mut self, input: Input) {
        match input {
            Input::Mode(v) => self.kind = v,
            Input::Retries(n) => self.retries = n,
            Input::Markers(s) => self.markers = s,
            Input::Program(s) => self.program = s,
            Input::Args(s) => self.args = s,
            Input::Directory(s) => self.directory = s,
            Input::Approval(v) => self.approval = v,
        }
    }
    pub fn config(&self) -> AppResult<Option<VerificationGateConfig>> {
        let list = |s: &str| -> AppResult<Vec<String>> {
            if s.trim_start().starts_with('[') {
                return serde_json::from_str(s)
                    .map_err(|_| AppError::Validation("Invalid JSON list".into()));
            }
            if s.trim().is_empty() {
                return Ok(vec![]);
            }
            Ok(s.split(',').map(|x| x.trim().to_owned()).collect())
        };
        let rule = match self.kind {
            Kind::Off => return Ok(None),
            Kind::Json => VerificationRule::JsonObject,
            Kind::Sections => VerificationRule::RequiredSections(list(&self.markers)?),
            Kind::Contains => VerificationRule::ContainsAll(list(&self.markers)?),
            Kind::Command => VerificationRule::Command {
                program: self.program.trim().into(),
                args: list(&self.args)?,
                working_dir: self.directory.trim().into(),
                approval: self.approval,
            },
        };
        let gate = VerificationGateConfig {
            rule,
            max_retries: self.retries,
        };
        gate.validate()?;
        Ok(Some(gate))
    }
}
