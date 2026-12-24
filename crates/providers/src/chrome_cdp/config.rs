use crate::validate_thread;
use core_domain::{AppError, AppResult};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, io::ErrorKind, path::Path};
use tokio::fs;
use url::Url;

const DEFAULTS: &str = include_str!("chrome_selectors.json");
const FILE: &str = "chrome_selectors.json";
static CONFIG_INIT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selectors {
    pub home: String,
    thread_path: String,
    login: String,
    model_picker: String,
    model_options: String,
    more_models: String,
    composer: String,
    #[serde(default)]
    attachment_preview: Option<String>,
    submit: String,
    stop: String,
    assistant: String,
    finished: String,
}

impl Selectors {
    pub async fn load(dir: &Path, host: &str) -> AppResult<Self> {
        let path = dir.join(FILE);
        let guard = CONFIG_INIT.lock().await;
        if !fs::try_exists(&path).await? {
            fs::create_dir_all(dir).await?;
            // Never overwrite edits, including when two providers start together.
            match fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .await
            {
                Ok(mut file) => {
                    use tokio::io::AsyncWriteExt;
                    file.write_all(DEFAULTS.as_bytes()).await?;
                    file.flush().await?;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        drop(guard);
        let data = fs::read(path).await?;
        let mut sites: HashMap<String, Selectors> = serde_json::from_slice(&data)
            .map_err(|e| AppError::Validation(format!("invalid {FILE} at line {}", e.line())))?;
        let site = sites
            .remove(host)
            .ok_or_else(|| AppError::Validation(format!("missing {host} selectors")))?;
        let url = Url::parse(&site.home)
            .map_err(|_| AppError::Validation("invalid browser home".into()))?;
        if url.scheme() != "https"
            || url.host_str() != Some(host)
            || url.port().is_some()
            || url.password().is_some()
            || !url.username().is_empty()
            || url.query().is_some()
            || url.fragment().is_some()
            || !site.thread_path.starts_with('/')
            || !site.thread_path.ends_with('/')
            || !site
                .thread_path
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'-' | b'_'))
            || [
                &site.model_picker,
                &site.model_options,
                &site.composer,
                &site.submit,
                &site.stop,
                &site.assistant,
                &site.login,
                &site.finished,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(AppError::Validation(format!(
                "invalid {host} selector configuration"
            )));
        }
        Ok(site)
    }

    pub fn page(&self, thread: Option<&str>) -> AppResult<String> {
        let Some(id) = thread else {
            return Ok(self.home.to_owned());
        };
        validate_thread(id)?;
        let mut url = Url::parse(&self.home)
            .map_err(|_| AppError::Validation("invalid browser home".into()))?;
        url.set_path(&format!("{}{id}", self.thread_path));
        Ok(url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn creates_reloads_and_validates_external_selectors() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let host = "chatgpt.com";
        let cfg = Selectors::load(dir.path(), host).await?;
        assert_eq!(cfg.page(Some("a-1"))?, "https://chatgpt.com/c/a-1");
        let claude = Selectors::load(dir.path(), "claude.ai").await?;
        assert_eq!(claude.page(Some("b"))?, "https://claude.ai/chat/b");
        let path = dir.path().join(FILE);
        fs::write(&path, DEFAULTS.replace("#prompt-textarea", "#custom")).await?;
        assert!(Selectors::load(dir.path(), host)
            .await?
            .composer
            .contains("#custom"));
        fs::write(
            &path,
            DEFAULTS.replace("https://chatgpt.com", "https://example.invalid"),
        )
        .await?;
        assert!(Selectors::load(dir.path(), host).await.is_err());
        fs::write(&path, "{").await?;
        assert!(Selectors::load(dir.path(), host).await.is_err());
        assert_eq!(fs::read_to_string(&path).await?, "{");
        Ok(())
    }
}
