use super::*;
use std::{io::Write, path::Path};
use uuid::Uuid;

#[derive(Clone)]
pub enum Source {
    Tool(ChatId, ToolCallId),
    Code {
        label: String,
        body: Arc<str>,
    },
    File {
        message: MessageId,
        ordinal: u32,
        name: String,
    },
}

#[derive(Clone)]
pub enum Input {
    Open(Source),
    Loaded(Uuid, Result<Option<Arc<str>>, String>),
    CopyFile(MessageId, u32),
    CopyTool(ChatId, ToolCallId),
    CopyFailed,
    Save(Source),
    Saved(Option<Uuid>, Result<bool, String>),
    Page(usize),
}

pub struct Preview {
    key: Uuid,
    pub source: Source,
    pub content: Content,
    pub status: Option<(String, bool)>,
    pub page: usize,
}

pub enum Content {
    Loading,
    Text(Arc<str>),
    Unavailable(String),
}

impl Source {
    pub fn filename(&self) -> String {
        match self {
            Self::Tool(_, id) => format!("tool-{id}.json"),
            Self::File { name, .. } => safe_name(name).unwrap_or_else(|| "attachment".into()),
            Self::Code { label, .. } => code_name(label),
        }
    }

    pub async fn bytes(&self, e: &MeshOrchestrator) -> AppResult<Vec<u8>> {
        match self {
            Self::Tool(chat, id) => Ok(e.tool_output(*chat, *id).await?.into_bytes()),
            Self::Code { body, .. } => Ok(body.as_bytes().to_vec()),
            Self::File {
                message, ordinal, ..
            } => e
                .attachment_bytes(*message, *ordinal)
                .await?
                .ok_or(AppError::Attachment(
                "Original unavailable. Older messages may only contain a filename or thumbnail.",
            )),
        }
    }

    async fn save(self, e: MeshOrchestrator, lang: UiLanguage) -> AppResult<bool> {
        let bytes = self.bytes(&e).await?;
        let mut name = self.filename();
        // Older conversions only retained PNG data even for a GIF or WebP.
        if matches!(self, Self::File { .. })
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            && !name.to_ascii_lowercase().ends_with(".png")
        {
            name = Path::new(&name)
                .with_extension("png")
                .to_string_lossy()
                .into_owned();
        }
        let Some(file) = rfd::AsyncFileDialog::new()
            .set_title(lang.tr("Save artifact"))
            .set_file_name(name)
            .save_file()
            .await
        else {
            return Ok(false);
        };
        let path = file.path().to_path_buf();
        tokio::task::spawn_blocking(move || write_file(&path, &bytes))
            .await
            .map_err(|_| AppError::Attachment("Save failed."))??;
        Ok(true)
    }
}

// Never treat a filename in a model response as a directory or a target path.
fn safe_name(raw: &str) -> Option<String> {
    let name = raw.rsplit(['/', '\\']).next()?.trim_matches([' ', '.']);
    let stem = name.split('.').next()?.trim().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "NUL" | "AUX")
        || (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.ends_with(|c: char| c.is_ascii_digit());
    if device
        || name.is_empty()
        || name.len() > 220
        || name.chars().any(|c| {
            c.is_control()
                || "<>:\"|?*".contains(c)
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(name.to_owned())
}

fn code_name(label: &str) -> String {
    let mut parts = label.split_whitespace();
    let language = parts.next().unwrap_or_default();
    for part in std::iter::once(language).chain(parts) {
        let file = part
            .split_once('=')
            .map_or(part, |(_, value)| value)
            .trim_matches(['"', '\'']);
        if let Some(name) = safe_name(file)
            .filter(|s| s.contains('.') || matches!(s.as_str(), "Makefile" | "Dockerfile"))
        {
            return name;
        }
    }
    let ext = match language.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "rs",
        "python" | "py" => "py",
        "javascript" | "js" => "js",
        "typescript" | "ts" => "ts",
        "bash" | "shell" | "sh" => "sh",
        "c++" | "cpp" => "cpp",
        "c#" | "csharp" => "cs",
        "powershell" | "ps1" => "ps1",
        "markdown" | "md" => "md",
        "yaml" | "yml" => "yaml",
        "html" => "html",
        "css" => "css",
        "sql" => "sql",
        "json" => "json",
        "go" => "go",
        "java" => "java",
        "toml" => "toml",
        "c" => "c",
        "xml" => "xml",
        "tsx" => "tsx",
        _ => "txt",
    };
    format!("snippet.{ext}")
}

// Write next to the chosen target so an interrupted write never truncates it.
pub fn write_file(path: &Path, bytes: &[u8]) -> AppResult<()> {
    let parent = path
        .parent()
        .ok_or(AppError::Attachment("Choose a file location."))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| AppError::Io(e.error))?;
    Ok(())
}

impl App {
    pub fn artifact_update(&mut self, input: Input) -> Task<Msg> {
        let lang = self.language();
        match input {
            Input::Open(source) => {
                let key = Uuid::now_v7();
                let content = match &source {
                    Source::Code { body, .. } => Content::Text(Arc::clone(body)),
                    Source::File { .. } | Source::Tool(..) => Content::Loading,
                };
                let task = if let Source::Tool(chat, id) = source {
                    let Some(e) = self.engine.clone() else {
                        return Task::none();
                    };
                    Task::perform(
                        async move {
                            e.tool_output(chat, id)
                                .await
                                .map(|s| Some(Arc::from(s)))
                                .map_err(error)
                        },
                        move |r| Msg::Artifact(Input::Loaded(key, r)),
                    )
                } else if let Source::File {
                    message, ordinal, ..
                } = &source
                {
                    let Some(engine) = self.engine.clone() else {
                        return Task::none();
                    };
                    let (id, n) = (*message, *ordinal);
                    Task::perform(
                        async move {
                            engine
                                .attachment_text(id, n)
                                .await
                                .map(|s| s.map(Arc::from))
                                .map_err(error)
                        },
                        move |r| Msg::Artifact(Input::Loaded(key, r)),
                    )
                } else {
                    Task::none()
                };
                self.artifact = Some(Preview {
                    key,
                    source,
                    content,
                    status: None,
                    page: 0,
                });
                return task;
            }
            Input::Loaded(key, result) => {
                if let Some(p) = self.artifact.as_mut().filter(|p| p.key == key) {
                    p.content=match result {
                        Ok(Some(value))=>Content::Text(value),
                        Ok(None)=>Content::Unavailable("Only the filename was saved in this older chat. Attach the original again to preview or export it.".into()),
                        Err(reason)=>Content::Unavailable(reason),
                    };
                }
            }
            Input::CopyTool(chat, id) => {
                if let Some(e) = self.engine.clone() {
                    return Task::perform(
                        async move { e.tool_output(chat, id).await },
                        |r| match r {
                            Ok(s) => Msg::CopyCode(Arc::from(s)),
                            Err(_) => Msg::Artifact(Input::CopyFailed),
                        },
                    );
                }
            }
            Input::CopyFile(message, ordinal) => {
                if let Some(e) = self.engine.clone() {
                    return Task::perform(
                        async move { e.attachment_text(message, ordinal).await },
                        |result| match result {
                            Ok(Some(text)) => Msg::CopyCode(Arc::from(text)),
                            _ => Msg::Artifact(Input::CopyFailed),
                        },
                    );
                }
            }
            Input::CopyFailed => self.notice = Some(("Document text is unavailable.".into(), true)),
            Input::Save(source) => {
                if self.exporting {
                    return Task::none();
                }
                if let Some(e) = self.engine.clone() {
                    self.exporting = true;
                    let key = self.artifact.as_ref().map(|p| p.key);
                    return Task::perform(
                        async move { source.save(e, lang).await.map_err(error) },
                        move |r| Msg::Artifact(Input::Saved(key, r)),
                    );
                }
            }
            Input::Saved(key, result) => {
                self.exporting = false;
                let status = match result {
                    Ok(false) => return Task::none(),
                    Ok(true) => ("File saved".into(), false),
                    Err(reason) => (reason, true),
                };
                if let Some(p) = self.artifact.as_mut().filter(|p| Some(p.key) == key) {
                    p.status = Some(status);
                } else {
                    self.notice = Some(status);
                }
            }
            Input::Page(page) => {
                if let Some(p) = &mut self.artifact {
                    use iced::widget::scrollable;
                    p.page = page;
                    return iced::widget::operation::snap_to(
                        iced::widget::Id::new("artifact-body"),
                        scrollable::RelativeOffset::START,
                    );
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_names_are_leaf_names_only() {
        assert_eq!(code_name("rust src/main.rs"), "main.rs");
        assert_eq!(code_name("python"), "snippet.py");
        assert_eq!(code_name("js filename=../../out.js"), "out.js");
        assert_eq!(code_name(r"rust C:\foo\CON.rs"), "snippet.rs");
        assert_eq!(code_name("sql name=bad:x.sql"), "snippet.sql");
        assert!(safe_name("..").is_none());
    }
}
