use super::config::Selectors;
use core_domain::{AppError, AppResult, ProviderKind};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{fs, process::Command};

const OVERRIDE: &str = "AGENT_MESH_CHROME_PATH";

pub struct ChromeDiscovery {
    pub(super) app_data: PathBuf,
    pub(super) profile: PathBuf,
    pub(super) host: &'static str,
}

impl ChromeDiscovery {
    pub fn new(app_data: &Path, kind: ProviderKind, name: &str) -> AppResult<Self> {
        let (provider, host) = match kind {
            ProviderKind::ChatGpt => ("chatgpt", "chatgpt.com"),
            ProviderKind::ClaudeDesktop => ("claude", "claude.ai"),
            _ => return Err(AppError::Validation("unsupported Chrome provider".into())),
        };
        if name.trim().is_empty()
            || name.len() > 128
            || name.trim() != name
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        {
            return Err(AppError::Validation("invalid Chrome profile name".into()));
        }
        Ok(Self {
            app_data: app_data.to_owned(),
            profile: app_data.join("chrome-profiles").join(provider).join(name),
            host,
        })
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile
    }

    pub fn find() -> AppResult<PathBuf> {
        let candidates = match env::var_os(OVERRIDE) {
            Some(path) => vec![PathBuf::from(path)],
            None => candidates(),
        };
        candidates
            .into_iter()
            .find(|path| path.is_file())
            .ok_or_else(|| AppError::NotFound(format!("Google Chrome, check {OVERRIDE}")))
    }

    pub(super) async fn checked_profile(&self) -> AppResult<PathBuf> {
        if !fs::try_exists(&self.profile).await? {
            return Err(AppError::Auth(
                "open the isolated Chrome login window first".into(),
            ));
        }
        let profile = fs::canonicalize(&self.profile).await?;
        let root = fs::canonicalize(&self.app_data).await?;
        if !profile.starts_with(root.join("chrome-profiles"))
            || profile
                != root.join(
                    self.profile
                        .strip_prefix(&self.app_data)
                        .map_err(|_| AppError::Validation("invalid profile location".into()))?,
                )
        {
            return Err(AppError::Validation(
                "profile must stay under app data".into(),
            ));
        }
        Ok(profile)
    }

    pub async fn open_login_browser(&self) -> AppResult<()> {
        let executable = Self::find()?;
        let site = Selectors::load(&self.app_data, self.host).await?;
        fs::create_dir_all(&self.profile).await?;
        let profile = self.checked_profile().await?;
        let mut child = Command::new(executable)
            .args(launch_args(&profile, &site.home))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        tokio::spawn(async move {
            if child.wait().await.is_err() {
                tracing::warn!("Chrome process wait failed");
            }
        });
        tracing::info!("Opened isolated Chrome profile for manual login");
        Ok(())
    }
}

fn candidates() -> Vec<PathBuf> {
    match env::consts::OS {
        "windows" => ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(|root| PathBuf::from(root).join(r"Google\Chrome\Application\chrome.exe"))
            .collect(),
        "macos" => [
            Some(PathBuf::from("/Applications")),
            env::var_os("HOME").map(|p| PathBuf::from(p).join("Applications")),
        ]
        .into_iter()
        .flatten()
        .map(|dir| dir.join("Google Chrome.app/Contents/MacOS/Google Chrome"))
        .collect(),
        _ => [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/opt/google/chrome/chrome",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect(),
    }
}

fn launch_args(profile: &Path, home: &str) -> Vec<OsString> {
    let mut dir = OsString::from("--user-data-dir=");
    dir.push(profile);
    vec![
        dir,
        "--remote-debugging-address=127.0.0.1".into(),
        "--remote-debugging-port=0".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--new-window".into(),
        home.into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_and_macos_paths_are_one_native_argument() {
        for path in [
            r"C:\App Data\chrome-profiles\chatgpt\My Profile",
            "/Users/test/Library/Application Support/chrome-profiles/claude/work",
        ] {
            let args = launch_args(Path::new(path), "https://chatgpt.com/");
            assert_eq!(args[0], OsString::from(format!("--user-data-dir={path}")));
            assert!(args.contains(&OsString::from("--remote-debugging-port=0")));
            assert!(args.contains(&OsString::from("--remote-debugging-address=127.0.0.1")));
            assert!(!args
                .iter()
                .any(|s| s.to_string_lossy().contains("allow-origins")));
        }
    }

    #[test]
    fn isolated_profiles_reject_traversal() -> AppResult<()> {
        let root = Path::new("data");
        for name in ["", "..", "../other", r"..\other", "C:drive"] {
            assert!(ChromeDiscovery::new(root, ProviderKind::ChatGpt, name).is_err());
        }
        let gpt = ChromeDiscovery::new(root, ProviderKind::ChatGpt, "work")?;
        let claude = ChromeDiscovery::new(root, ProviderKind::ClaudeDesktop, "work")?;
        assert_ne!(gpt.profile_dir(), claude.profile_dir());
        assert_eq!(gpt.profile_dir(), root.join("chrome-profiles/chatgpt/work"));
        Ok(())
    }
}
