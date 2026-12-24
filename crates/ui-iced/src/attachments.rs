use super::*;
use image::{DynamicImage, ImageFormat, RgbaImage};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

const MAX_PIXELS: u64 = 32_000_000;
const MAX_DIMENSION: u32 = 16_384;
const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
const IMAGE_ERROR: &str = "Cannot decode this image. Try a PNG or JPEG under 32 megapixels.";
const DOC_ERROR: &str = "Cannot read this document. Use a text PDF, DOCX or UTF-8 file.";
const SIZE_ERROR: &str = "Choose files up to 12 MiB in total.";

fn invalid(reason: &str) -> AppError {
    AppError::Validation(reason.into())
}

fn dimensions(w: u32, h: u32) -> AppResult<()> {
    if w == 0 || h == 0 || w.max(h) > MAX_DIMENSION || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(invalid(IMAGE_ERROR));
    }
    Ok(())
}

fn picture(
    name: String,
    image: DynamicImage,
    original: Option<(Vec<u8>, ImageFormat)>,
) -> AppResult<Attachment> {
    let small = image.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE).to_rgba8();
    let mut preview = RgbaImage::new(PREVIEW_SIDE, PREVIEW_SIDE);
    image::imageops::replace(
        &mut preview,
        &small,
        ((PREVIEW_SIDE - small.width()) / 2).into(),
        ((PREVIEW_SIDE - small.height()) / 2).into(),
    );
    let (size, body) = match original {
        Some((bytes, ImageFormat::Jpeg)) => (bytes.len(), AttachmentBody::Jpeg(bytes.into())),
        Some((bytes, ImageFormat::Png)) => (bytes.len(), AttachmentBody::Png(bytes.into())),
        other => {
            // A screenshot, BMP, WebP or first GIF frame becomes a portable PNG.
            let mut buf = Cursor::new(Vec::new());
            image
                .write_to(&mut buf, ImageFormat::Png)
                .map_err(|_| invalid(IMAGE_ERROR))?;
            let png = buf.into_inner();
            if png.len() > MAX_ATTACHMENT_BYTES {
                return Err(invalid(SIZE_ERROR));
            }
            match other {
                Some((bytes, _)) => (
                    bytes.len(),
                    AttachmentBody::ConvertedImage {
                        png: png.into(),
                        original: bytes.into(),
                    },
                ),
                None => (png.len(), AttachmentBody::Png(png.into())),
            }
        }
    };
    Ok(Attachment {
        preview: AttachmentPreview {
            name,
            size: size as u32,
            thumbnail: Some(preview.into_raw().into()),
        },
        body,
    })
}

fn docx(bytes: &[u8]) -> AppResult<String> {
    use quick_xml::events::Event;
    let bad = || invalid(DOC_ERROR);
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| bad())?;
    let doc = archive.by_name("word/document.xml").map_err(|_| bad())?;
    let mut xml = Vec::new();
    doc.take(MAX_XML_BYTES as u64 + 1).read_to_end(&mut xml)?;
    if xml.len() > MAX_XML_BYTES {
        return Err(invalid("Word document is too large."));
    }
    let mut reader = quick_xml::Reader::from_reader(xml.as_slice());
    let mut in_text = false;
    let mut out = String::new();
    loop {
        match reader.read_event().map_err(|_| bad())? {
            Event::Start(e) if e.name().as_ref() == b"w:t" => in_text = true,
            Event::End(e) if e.name().as_ref() == b"w:t" => in_text = false,
            Event::End(e) if e.name().as_ref() == b"w:p" => out.push('\n'),
            Event::Empty(e) if e.name().as_ref() == b"w:br" => out.push('\n'),
            Event::Empty(e) if e.name().as_ref() == b"w:tab" => out.push('\t'),
            Event::Text(e) if in_text => out.push_str(&e.xml_content().map_err(|_| bad())?),
            Event::GeneralRef(e) if in_text => {
                let entity = format!("&{};", e.decode().map_err(|_| bad())?);
                out.push_str(&quick_xml::escape::unescape(&entity).map_err(|_| bad())?);
            }
            Event::DocType(_) => return Err(bad()),
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

pub(super) fn decode(bytes: &[u8], format: ImageFormat) -> AppResult<DynamicImage> {
    let reader = || image::io::Reader::with_format(Cursor::new(bytes), format);
    let (w, h) = reader()
        .into_dimensions()
        .map_err(|_| invalid(IMAGE_ERROR))?;
    dimensions(w, h)?;
    let mut decoder = reader();
    let mut limits = image::io::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(192 * 1024 * 1024);
    decoder.limits(limits);
    decoder.decode().map_err(|_| invalid(IMAGE_ERROR))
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
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(invalid(SIZE_ERROR));
    }
    if let Ok(format) = image::guess_format(&bytes) {
        let decoded = decode(&bytes, format)?;
        return picture(name, decoded, Some((bytes, format)));
    }
    let size = bytes.len() as u32;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let content = match ext.as_str() {
        "pdf" if bytes.starts_with(b"%PDF-") => {
            pdf_extract::extract_text_from_mem(&bytes).map_err(|_| invalid(DOC_ERROR))?
        }
        "docx" => docx(&bytes)?,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "pdf" => {
            return Err(invalid("Invalid image or PDF."))
        }
        _ => String::from_utf8(std::mem::take(&mut bytes)).map_err(|_| invalid(DOC_ERROR))?,
    };
    if content.trim().is_empty()
        || content
            .chars()
            .any(|c| c.is_control() && !c.is_whitespace())
    {
        return Err(invalid(
            "No readable text found. For a scan, attach a screenshot instead.",
        ));
    }
    Ok(Attachment {
        preview: AttachmentPreview {
            name,
            size,
            thumbnail: None,
        },
        body: if bytes.is_empty() {
            AttachmentBody::Text(content.into())
        } else {
            AttachmentBody::Document {
                text: content.into(),
                original: bytes.into(),
            }
        },
    })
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
