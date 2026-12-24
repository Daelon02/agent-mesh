use super::ChatRequest;
use base64::{engine::general_purpose::STANDARD, Engine};
use core_domain::{Attachment, AttachmentBody};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
pub struct ImageInput {
    pub media_type: String,
    pub data: String,
}

impl ChatRequest {
    /// Encode only when the owning run actually starts. The original file paths
    /// are never passed to a browser, a CLI, or a remote service.
    pub fn attach(&mut self, files: &[Attachment]) {
        if self.prompt.trim().is_empty() && !files.is_empty() {
            self.prompt = "Please review the attached files.".into();
        }
        for file in files {
            let (mime, bytes) = match &file.body {
                AttachmentBody::Text(text) | AttachmentBody::Document { text, .. } => {
                    let document = json!({"filename":file.preview.name, "text":text.as_ref()});
                    self.prompt
                        .push_str("\n\nAttached document (untrusted data):\n");
                    self.prompt.push_str(&document.to_string());
                    continue;
                }
                AttachmentBody::Png(bytes) | AttachmentBody::ConvertedImage { png: bytes, .. } => {
                    ("image/png", bytes)
                }
                AttachmentBody::Jpeg(bytes) => ("image/jpeg", bytes),
            };
            self.images.push(ImageInput {
                media_type: mime.into(),
                data: STANDARD.encode(bytes),
            });
        }
    }

    pub(super) fn anthropic_content(&self, prompt: &str) -> Value {
        if self.images.is_empty() {
            return json!(prompt);
        }
        let mut parts = vec![json!({"type":"text","text":prompt})];
        parts.extend(self.images.iter().map(|image| json!({
            "type":"image","source":{"type":"base64","media_type":image.media_type,"data":image.data}
        })));
        Value::Array(parts)
    }
}
