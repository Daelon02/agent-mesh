use super::*;
pub(super) use attachment_codec::decode;
#[cfg(test)]
use attachment_codec::DOC_ERROR;
use attachment_codec::{dimensions, picture, IMAGE_ERROR, SIZE_ERROR};
use image::{DynamicImage, RgbaImage};
use std::{fs::File, io::Read, path::Path};

fn invalid(reason: &str) -> AppError {
    AppError::Validation(reason.into())
}

pub(super) fn load(path: &Path) -> AppResult<Attachment> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("Invalid filename."))?
        .to_owned();
    if !path.is_file() {
        return Err(invalid("Choose a regular file, not a folder."));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_ATTACHMENT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    attachment_codec::attachment(name, bytes)
}

fn read_files(paths: Vec<PathBuf>) -> AppResult<Vec<Attachment>> {
    if paths.len() > MAX_ATTACHMENTS {
        return Err(invalid("Choose up to six files."));
    }
    let mut files = Vec::new();
    let mut total = 0;
    for path in paths {
        let file = load(&path)?;
        validate_attachments(std::slice::from_ref(&file))?;
        total += file.preview.size as usize;
        if total > MAX_ATTACHMENT_BYTES {
            return Err(invalid(SIZE_ERROR));
        }
        files.push(file);
    }
    validate_attachments(&files)?;
    Ok(files)
}

fn clipboard() -> AppResult<Vec<Attachment>> {
    let mut clipboard = arboard::Clipboard::new().map_err(|_| invalid("Clipboard unavailable."))?;
    // Only native file lists are accepted. Pasted path-like text is never opened.
    if let Ok(paths) = clipboard.get().file_list() {
        if !paths.is_empty() {
            return read_files(paths);
        }
    }
    let bitmap = match clipboard.get_image() {
        Ok(image) => image,
        Err(arboard::Error::ContentNotAvailable) => return Ok(Vec::new()),
        Err(_) => return Err(invalid("Cannot read this clipboard image.")),
    };
    screenshot(bitmap)
}

fn screenshot(bitmap: arboard::ImageData<'_>) -> AppResult<Vec<Attachment>> {
    let w = u32::try_from(bitmap.width).map_err(|_| invalid(IMAGE_ERROR))?;
    let h = u32::try_from(bitmap.height).map_err(|_| invalid(IMAGE_ERROR))?;
    dimensions(w, h)?;
    let pixels =
        RgbaImage::from_raw(w, h, bitmap.bytes.into_owned()).ok_or_else(|| invalid(IMAGE_ERROR))?;
    Ok(vec![picture(
        "Screenshot.png".into(),
        DynamicImage::ImageRgba8(pixels),
        None,
    )?])
}

#[derive(Clone)]
pub struct Card {
    pub name: String,
    pub size: u32,
    pub image: Option<iced::widget::image::Handle>,
}

impl From<&AttachmentPreview> for Card {
    fn from(meta: &AttachmentPreview) -> Self {
        Self {
            name: meta.name.to_owned(),
            size: meta.size,
            image: meta.thumbnail.as_ref().map(|data| {
                iced::widget::image::Handle::from_rgba(PREVIEW_SIDE, PREVIEW_SIDE, data.to_vec())
            }),
        }
    }
}

#[derive(Clone)]
pub enum Source {
    Picker,
    Drop(PathBuf),
    Clipboard,
}

impl Source {
    async fn read(self, lang: UiLanguage) -> AppResult<Vec<Attachment>> {
        let paths = match self {
            Self::Picker => rfd::AsyncFileDialog::new()
                .set_title(lang.tr("Attach images, documents or text files"))
                .pick_files()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|item| item.path().to_owned())
                .collect(),
            Self::Drop(path) => vec![path],
            Self::Clipboard => return worker(clipboard).await,
        };
        worker(move || read_files(paths)).await
    }
}

async fn worker(
    load: impl FnOnce() -> AppResult<Vec<Attachment>> + Send + 'static,
) -> AppResult<Vec<Attachment>> {
    // Limit peak memory even if a large group of pictures is dropped at once.
    static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = READERS.acquire().await.map_err(|_| AppError::Cancelled)?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        load()
    })
    .await
    .map_err(|_| invalid("Could not process attachment."))?
}

#[derive(Default)]
pub struct Draft {
    pub files: Vec<Attachment>,
    pub cards: Vec<Card>,
    pub loading: usize,
}

#[derive(Default)]
pub struct Attachments {
    pub drafts: HashMap<ChatId, Draft>,
    pub hovered: Option<ChatId>,
    pub dragging: bool,
}

#[derive(Clone)]
pub enum Input {
    Over(ChatId),
    Hover(bool),
    Begin(Option<ChatId>, Source),
    Loaded(ChatId, Result<Vec<Attachment>, String>),
    Remove(ChatId, usize),
}

pub fn event(event: iced::Event, status: iced::event::Status, _: iced::window::Id) -> Option<Msg> {
    use iced::{keyboard, window::Event as Window, Event};
    let input = match event {
        Event::Window(Window::FileDropped(path)) => Input::Begin(None, Source::Drop(path)),
        Event::Window(Window::FileHovered(_)) => Input::Hover(true),
        Event::Window(Window::FilesHoveredLeft) => Input::Hover(false),
        // The focused composer uses its own paste binding. Do not take paste events from
        // search, dialogs, or another editor.
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            ..
        }) if status == iced::event::Status::Ignored
            && modifiers.command()
            && !modifiers.alt()
            && (key.as_ref() == keyboard::Key::Character("v")
                || physical_key == keyboard::key::Physical::Code(keyboard::key::Code::KeyV)) =>
        {
            Input::Begin(None, Source::Clipboard)
        }
        _ => return None,
    };
    Some(Msg::Attach(input))
}

impl App {
    pub fn attachment_target(&self) -> Option<ChatId> {
        let s = self.feed.data.selection;
        self.attachments
            .hovered
            .filter(|id| Some(*id) == s.split || Some(*id) == s.chat)
            .or(s.chat)
    }

    pub fn attach(&mut self, input: Input) -> Task<Msg> {
        let lang = self.language();
        use Input::*;
        match input {
            Over(id) => self.attachments.hovered = Some(id),
            Hover(active) => self.attachments.dragging = active,
            Begin(target, source) => {
                self.attachments.dragging = false;
                let Some(id) = target.or_else(|| self.attachment_target()) else {
                    return Task::none();
                };
                if self.tab != Tab::Chats
                    || self.viewer.is_some()
                    || self.artifact.is_some()
                    || self.form.is_some()
                    || self.picker.is_some()
                    || self.busy_composers.contains(&id)
                {
                    return Task::none();
                }
                let draft = self.attachments.drafts.entry(id).or_default();
                if draft.files.len() + draft.loading >= MAX_ATTACHMENTS {
                    self.notice = Some(("Up to six attachments per message.".into(), true));
                    return Task::none();
                }
                draft.loading += 1;
                return Task::perform(
                    async move { source.read(lang).await.map_err(error) },
                    move |result| Msg::Attach(Loaded(id, result)),
                );
            }
            Loaded(id, result) => {
                let Some(draft) = self.attachments.drafts.get_mut(&id) else {
                    return Task::none();
                };
                draft.loading = draft.loading.saturating_sub(1);
                let result = result.and_then(|files| {
                    let previous = draft.files.len();
                    draft.files.extend(files);
                    if let Err(e) = validate_attachments(&draft.files) {
                        draft.files.truncate(previous);
                        return Err(error(e));
                    }
                    if draft.files.len() != previous {
                        self.autosave.files(id);
                    }
                    draft.cards.extend(
                        draft.files[previous..]
                            .iter()
                            .map(|file| Card::from(&file.preview)),
                    );
                    Ok(())
                });
                if let Err(e) = result {
                    self.notice = Some((e, true));
                }
            }
            Remove(id, index) => {
                if let Some(draft) = self
                    .attachments
                    .drafts
                    .get_mut(&id)
                    .filter(|d| index < d.files.len() && !self.busy_composers.contains(&id))
                {
                    draft.files.remove(index);
                    draft.cards.remove(index);
                    self.autosave.files(id);
                }
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn clipboard_rgba_becomes_a_real_png_with_transparency() -> AppResult<()> {
        let rgba = [200, 120, 55, 140, 0, 0, 0, 0];
        let files = screenshot(arboard::ImageData {
            width: 2,
            height: 1,
            bytes: rgba.as_slice().into(),
        })?;
        validate_attachments(&files)?;
        let AttachmentBody::Png(bytes) = &files[0].body else {
            return Err(invalid(IMAGE_ERROR));
        };
        let pixels = image::load_from_memory(bytes)
            .map_err(|_| invalid(IMAGE_ERROR))?
            .to_rgba8();
        assert_eq!(pixels.as_raw().as_slice(), &rgba);
        assert!(dimensions(10_000, 10_000).is_err());
        assert!(validate_attachments(&vec![files[0].clone(); MAX_ATTACHMENTS + 1]).is_err());
        Ok(())
    }

    #[test]
    fn office_body_is_decoded_and_binary_or_oversize_files_are_rejected() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("draft.docx");
        let mut zip = zip::ZipWriter::new(File::create(&path)?);
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .map_err(|_| invalid(DOC_ERROR))?;
        zip.write_all(
            "<w:document><w:p><w:t>Привіт &amp; &#65;</w:t></w:p></w:document>".as_bytes(),
        )?;
        drop(zip.finish().map_err(|_| invalid(DOC_ERROR))?);
        let files = read_files(vec![path])?;
        assert_eq!(files[0].body.text(), Some("Привіт & A\n"));
        let binary = dir.path().join("sample.bin");
        std::fs::write(&binary, [0, 1, 2])?;
        assert!(read_files(vec![binary]).is_err());
        let text = dir.path().join("large.txt");
        std::fs::write(&text, vec![b'A'; MAX_TEXT_BYTES + 1])?;
        assert!(read_files(vec![text]).is_err());
        assert!(load(dir.path()).is_err());
        Ok(())
    }
}
