use crate::{AppError, AppResult};
use std::sync::Arc;

pub const MAX_ATTACHMENTS: usize = 6;
pub const MAX_ATTACHMENT_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
pub const PREVIEW_SIDE: u32 = 96;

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
    Png(Arc<[u8]>),
    Jpeg(Arc<[u8]>),
}

impl AttachmentBody {
    pub fn image(&self) -> Option<&Arc<[u8]>> {
        match self {
            Self::Png(data) | Self::Jpeg(data) => Some(data),
            Self::Text(_) => None,
        }
    }
}

#[derive(Clone)]
pub struct Attachment {
    pub preview: AttachmentPreview,
    pub body: AttachmentBody,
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
            AttachmentBody::Text(content)
                if !content.trim().is_empty() && !content.contains('\0') =>
            {
                text += content.len();
                content.len()
            }
            AttachmentBody::Png(data) if data.starts_with(b"\x89PNG\r\n\x1a\n") => data.len(),
            AttachmentBody::Jpeg(data) if data.starts_with(&[255, 216, 255]) => data.len(),
            _ => {
                return Err(AppError::Validation(
                    "Empty or unsupported attachment.".into(),
                ))
            }
        };
        bytes += len.max(meta.size as usize);
        if bytes > MAX_ATTACHMENT_BYTES || text > MAX_TEXT_BYTES {
            return Err(AppError::Validation(
                "Attachments exceed 12 MiB or 256 KiB of extracted text per message.".into(),
            ));
        }
    }
    Ok(())
}
