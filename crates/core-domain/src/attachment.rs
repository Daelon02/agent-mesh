use crate::{AppError, AppResult, MessageId};
use std::sync::Arc;

pub const MAX_ATTACHMENTS: usize = 6;
pub const MAX_ATTACHMENT_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
pub const PREVIEW_SIDE: u32 = 96;

/// History listing without any binary payload. Ordinals are local to the message.
pub struct AttachmentInfo {
    pub message: MessageId,
    pub ordinal: u32,
    pub name: String,
    pub size: u32,
    pub is_image: bool,
}

/// Lightweight chat history metadata. Full images are loaded separately.
#[derive(Clone)]
pub struct AttachmentPreview {
    pub name: String,
    pub size: u32,
    /// Square RGBA, including transparent padding.
    pub thumbnail: Option<Arc<[u8]>>,
}

#[derive(Clone)]
pub enum AttachmentBody {
    Text(Arc<str>),
    Document { text: Arc<str>, original: Arc<[u8]> },
    ConvertedImage { png: Arc<[u8]>, original: Arc<[u8]> },
    Png(Arc<[u8]>),
    Jpeg(Arc<[u8]>),
}

impl AttachmentBody {
    pub fn image(&self) -> Option<&Arc<[u8]>> {
        match self {
            Self::Png(data) | Self::Jpeg(data) => Some(data),
            Self::ConvertedImage { png, .. } => Some(png),
            Self::Text(_) | Self::Document { .. } => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Document { text, .. } => Some(text),
            _ => None,
        }
    }

    pub fn original(&self) -> Option<&[u8]> {
        match self {
            Self::Document { original, .. } | Self::ConvertedImage { original, .. } => {
                Some(original)
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct Attachment {
    pub preview: AttachmentPreview,
    pub body: AttachmentBody,
}

/// Unsent composer contents. Never included in history or provider requests.
#[derive(Clone, Default)]
pub struct ChatDraft {
    pub text: String,
    pub files: Vec<Attachment>,
}

pub fn validate_attachments(files: &[Attachment]) -> AppResult<()> {
    if files.len() > MAX_ATTACHMENTS {
        return Err(AppError::Validation(format!(
            "Up to {MAX_ATTACHMENTS} attachments per message."
        )));
    }
    let mut bytes = 0;
    let mut text = 0;
    for file in files {
        let meta = &file.preview;
        if meta.name.trim().is_empty()
            || meta.name.len() > 1024
            || meta.name.contains(['/', '\\'])
            || meta.name.chars().any(char::is_control)
            || meta.size == 0
            || meta
                .thumbnail
                .as_ref()
                .is_some_and(|v| v.len() != (4 * PREVIEW_SIDE * PREVIEW_SIDE) as usize)
        {
            return Err(AppError::Validation("Invalid attachment metadata.".into()));
        }
        let len = match &file.body {
            AttachmentBody::Text(content) | AttachmentBody::Document { text: content, .. }
                if !content.trim().is_empty() && !content.contains('\0') =>
            {
                text += content.len();
                content.len()
            }
            AttachmentBody::Png(data) | AttachmentBody::ConvertedImage { png: data, .. }
                if data.starts_with(b"\x89PNG\r\n\x1a\n") =>
            {
                data.len()
            }
            AttachmentBody::Jpeg(data) if data.starts_with(&[255, 216, 255]) => data.len(),
            _ => {
                return Err(AppError::Validation(
                    "Empty or unsupported attachment.".into(),
                ))
            }
        };
        if file
            .body
            .original()
            .is_some_and(|data| data.len() != meta.size as usize)
        {
            return Err(AppError::Validation(
                "Invalid original attachment size.".into(),
            ));
        }
        bytes += len.max(meta.size as usize);
        if bytes > MAX_ATTACHMENT_BYTES || text > MAX_TEXT_BYTES {
            return Err(AppError::Validation(
                "Attachments exceed 12 MiB or 256 KiB of extracted text per message.".into(),
            ));
        }
    }
    Ok(())
}
