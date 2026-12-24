//! Common in-memory attachment processing for native and browser inputs.
//! Run decoding on a blocking worker. File names are metadata only.
use core_domain::*;
use image::{DynamicImage, ImageFormat, RgbaImage};
use std::{
    io::{Cursor, Read},
    path::Path,
};

const MAX_PIXELS: u64 = 32_000_000;
const MAX_DIMENSION: u32 = 16_384;
const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
pub const IMAGE_ERROR: &str = "Cannot decode this image. Try a PNG or JPEG under 32 megapixels.";
pub const DOC_ERROR: &str = "Cannot read this document. Use a text PDF, DOCX or UTF-8 file.";
pub const SIZE_ERROR: &str = "Choose files up to 12 MiB in total.";

fn invalid(reason: &str) -> AppError {
    AppError::Validation(reason.into())
}

pub fn dimensions(w: u32, h: u32) -> AppResult<()> {
    if w == 0 || h == 0 || w.max(h) > MAX_DIMENSION || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(invalid(IMAGE_ERROR));
    }
    Ok(())
}

pub fn picture(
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

pub fn decode(bytes: &[u8], format: ImageFormat) -> AppResult<DynamicImage> {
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

pub fn attachment(name: String, mut bytes: Vec<u8>) -> AppResult<Attachment> {
    if name.trim().is_empty()
        || name.len() > 1024
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid("Invalid filename."));
    }
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(invalid(SIZE_ERROR));
    }
    if let Ok(format) = image::guess_format(&bytes) {
        let decoded = decode(&bytes, format)?;
        return picture(name, decoded, Some((bytes, format)));
    }
    let size = bytes.len() as u32;
    let ext = Path::new(&name)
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

pub fn thumbnail_png(rgba: &[u8]) -> AppResult<Vec<u8>> {
    use image::ImageEncoder;
    if rgba.len() != (PREVIEW_SIDE * PREVIEW_SIDE * 4) as usize {
        return Err(invalid(IMAGE_ERROR));
    }
    let mut data = Vec::new();
    image::codecs::png::PngEncoder::new(&mut data)
        .write_image(rgba, PREVIEW_SIDE, PREVIEW_SIDE, image::ColorType::Rgba8)
        .map_err(|_| invalid(IMAGE_ERROR))?;
    Ok(data)
}
