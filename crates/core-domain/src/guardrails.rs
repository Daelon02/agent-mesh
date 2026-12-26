use crate::{contains_credentials, ApiServiceId, AppError, AppResult, ModelId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApiBudgetSettings {
    pub daily_warn_cents: Option<u32>,
    pub daily_limit_cents: Option<u32>,
    pub chat_limit_cents: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UtilityModelConfig {
    pub service_id: ApiServiceId,
    pub model: ModelId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GateApprovalPolicy {
    #[default]
    AskInInbox,
    AllowInProject,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum VerificationRule {
    JsonObject,
    RequiredSections(Vec<String>),
    ContainsAll(Vec<String>),
    Command {
        program: String,
        args: Vec<String>,
        working_dir: String,
        #[serde(default)]
        approval: GateApprovalPolicy,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationGateConfig {
    pub rule: VerificationRule,
    pub max_retries: u8,
}

fn safe_command(program: &str, args: &[String], dir: &str) -> bool {
    let exe = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let name = exe.strip_suffix(".exe").unwrap_or(&exe);
    let safe = |s: &str| {
        !contains_credentials(s)
            && !s.contains(char::is_control)
            && !s.contains([
                ';', '|', '&', '<', '>', '$', '\u{60}', '%', '{', '}', '"', '\'', '(', ')',
            ])
            && !s.starts_with("sk-")
    };
    crate::plugins::valid_stdio(program, args)
        && safe(program)
        && safe(dir)
        && dir.len() <= 2048
        && std::path::Path::new(dir).is_absolute()
        && !dir.starts_with("\\\\")
        && !dir.contains("..")
        && !matches!(
            name,
            "wsl"
                | "wslhost"
                | "busybox"
                | "ash"
                | "ksh"
                | "csh"
                | "tcsh"
                | "nu"
                | "elvish"
                | "xargs"
                | "winrs"
                | "osascript"
                | "node"
                | "ruby"
                | "perl"
                | "py"
                | "deno"
                | "bun"
                | "php"
                | "lua"
                | "npx"
                | "ssh"
        )
        && !name.starts_with("python")
        && ![
            ".js", ".vbe", ".wsf", ".psm1", ".psd1", ".bash", ".zsh", ".fish", ".py", ".com",
            ".scr", ".lnk",
        ]
        .iter()
        .any(|ext| name.ends_with(ext))
        && args.iter().all(|arg| {
            safe(arg)
                && !arg.contains('=')
                && !matches!(
                    arg.to_ascii_lowercase().as_str(),
                    "-c" | "/c"
                        | "-command"
                        | "-encodedcommand"
                        | "-enc"
                        | "--env"
                        | "--config"
                        | "--exec"
                )
        })
}

impl VerificationGateConfig {
    pub fn validate(&self) -> AppResult<()> {
        let valid = match &self.rule {
            VerificationRule::JsonObject => true,
            VerificationRule::RequiredSections(v) | VerificationRule::ContainsAll(v) => {
                (1..=12).contains(&v.len())
                    && v.iter().all(|s| {
                        !s.trim().is_empty()
                            && s.len() <= 256
                            && !s.contains(char::is_control)
                            && !contains_credentials(s)
                    })
            }
            VerificationRule::Command {
                program,
                args,
                working_dir,
                ..
            } => safe_command(program, args, working_dir),
        };
        if !valid || self.max_retries > 2 {
            return Err(AppError::Validation(
                "Invalid verification gate or unsafe command".into(),
            ));
        }
        Ok(())
    }
}
