use crate::{AppError, AppResult, EdgeMode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiLanguage {
    #[default]
    English,
    Ukrainian,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendShortcut {
    #[default]
    Enter,
    CtrlEnter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreset {
    #[default]
    GraphiteTeal,
    ObsidianAmber,
    MinimalMono,
    Nord,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontScale {
    Compact,
    #[default]
    Default,
    Large,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteAccessMode {
    #[default]
    Disabled,
    LoopbackOnly {
        port: u16,
    },
    TailscaleOnly {
        port: u16,
    },
    Lan {
        port: u16,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteSessionTtl {
    Days7,
    #[default]
    Days30,
    Days90,
}
impl RemoteSessionTtl {
    pub fn days(self) -> u64 {
        match self {
            Self::Days7 => 7,
            Self::Days30 => 30,
            Self::Days90 => 90,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RemoteControlSettings {
    pub mode: RemoteAccessMode,
    pub tls_enabled: bool,
    pub session_ttl: RemoteSessionTtl,
}
impl Default for RemoteControlSettings {
    fn default() -> Self {
        Self {
            mode: RemoteAccessMode::Disabled,
            tls_enabled: true,
            session_ttl: RemoteSessionTtl::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateCheck {
    #[default]
    Manual,
    OnStartup,
}

/// Only non-credential preferences belong here. Instructions go to every agent.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppSettings {
    #[serde(default)]
    pub remote_control: RemoteControlSettings,
    pub update_check: UpdateCheck,
    pub ui_language: UiLanguage,
    pub send_shortcut: SendShortcut,
    pub theme_preset: ThemePreset,
    pub ui_font_scale: FontScale,
    pub default_edge_mode: EdgeMode,
    pub global_instructions: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            remote_control: RemoteControlSettings::default(),
            update_check: UpdateCheck::default(),
            ui_language: UiLanguage::default(),
            send_shortcut: SendShortcut::default(),
            theme_preset: ThemePreset::default(),
            ui_font_scale: FontScale::default(),
            default_edge_mode: EdgeMode::Manual,
            global_instructions: String::new(),
        }
    }
}

impl AppSettings {
    pub fn validate(&self) -> AppResult<()> {
        if matches!(
            self.remote_control.mode,
            RemoteAccessMode::LoopbackOnly { port: 0 }
                | RemoteAccessMode::Lan { port: 0 }
                | RemoteAccessMode::TailscaleOnly { port: 0 }
        ) {
            return Err(AppError::Validation("Use a port from 1 to 65535.".into()));
        }
        if matches!(self.default_edge_mode, EdgeMode::Auto { max_hops: 0 }) {
            return Err(AppError::Validation("Max hops must be 1–255".into()));
        }
        let instructions = self.global_instructions.to_ascii_lowercase();
        if instructions.contains('\0') {
            return Err(AppError::Validation(
                "Instructions contain invalid characters.".into(),
            ));
        }
        // Reject recognizable credentials even when pasted into a rules file.
        let sensitive = [
            "bearer ",
            "-----begin private key",
            "-----begin rsa private key",
            "sk-proj-",
            "sk-ant-",
            "ghp_",
            "github_pat_",
            "ya29.",
        ];
        let assignments = [
            "api_key",
            "api-key",
            "apikey",
            "client_secret",
            "access_token",
            "refresh_token",
            "password",
            "authorization",
            "cookie",
            "token",
        ];
        let compact: String = instructions
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
            .collect();
        if sensitive.iter().any(|s| instructions.contains(s))
            || assignments.iter().any(|key| {
                compact
                    .match_indices(key)
                    .any(|(i, _)| compact[i + key.len()..].starts_with([':', '=']))
            })
        {
            return Err(AppError::Validation(
                "Remove credentials from global instructions before saving.".into(),
            ));
        }
        Ok(())
    }
}
