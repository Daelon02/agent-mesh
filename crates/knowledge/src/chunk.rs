use core_domain::*;
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};
use uuid::Uuid;

const BYTES: usize = 12 * 1024 * 1024;
const MAX_CHUNKS: usize = 2048;
const WINDOW: usize = 1200;
const OVERLAP: usize = 160;

fn invalid() -> AppError {
    AppError::Validation("Choose a readable document up to 12 MiB and 2048 chunks".into())
}

pub fn file(path: &Path) -> AppResult<(String, Vec<u8>)> {
    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(invalid)?;
    let f = std::fs::File::open(path)?;
    if !f.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    f.take(BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > BYTES {
        return Err(invalid());
    }
    Ok((title.into(), bytes))
}

pub fn parse(
    id: KnowledgeBaseId,
    title: String,
    bytes: Vec<u8>,
    kind: KnowledgeSource,
    at: i64,
) -> AppResult<(KnowledgeDocument, Vec<KnowledgeChunk>)> {
    let byte_len = bytes.len();
    if byte_len > BYTES || title.trim().is_empty() || looks_secret(&title) {
        return Err(invalid());
    }
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let chunks = match kind {
        KnowledgeSource::Chat => split(std::str::from_utf8(&bytes).map_err(|_| invalid())?)?,
        KnowledgeSource::File => {
            let doc = attachment_codec::attachment(title.clone(), bytes)?;
            split(doc.body.text().ok_or_else(invalid)?)?
        }
    };
    Ok((
        KnowledgeDocument {
            id: KnowledgeDocumentId(Uuid::now_v7()),
            collection_id: id,
            title,
            sha256,
            source_kind: kind,
            chunk_count: chunks.len() as u32,
            byte_len: byte_len as u64,
            created_at: at,
        },
        chunks,
    ))
}

// Walk at most one window ahead, tracking byte offsets on scalar boundaries.
pub fn split(text: &str) -> AppResult<Vec<KnowledgeChunk>> {
    if text.len() > BYTES || text.contains('\0') || text.trim().is_empty() {
        return Err(invalid());
    }
    if text.split_whitespace().any(|w| {
        let w = w.trim_matches(['"', '\'', ',', ';']);
        (w.len() > 20 && (w.starts_with("sk-") || w.starts_with("AIza") || w.starts_with("ghp_")))
            || w.starts_with("github_pat_")
    }) || text.contains("-----BEGIN PRIVATE KEY")
    {
        return Err(AppError::Validation(
            "Remove credentials before indexing".into(),
        ));
    }
    let mut result = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let mut ends = [0; 3];
        let mut limit = rest.len();
        for (n, (pos, ch)) in rest.char_indices().take(WINDOW + 1).enumerate() {
            if n == WINDOW {
                limit = pos;
                break;
            }
            if n < WINDOW / 2 {
                continue;
            }
            let end = pos + ch.len_utf8();
            match ch {
                '\n' => ends[0] = end,
                '.' | '!' | '?' | '…' => ends[1] = end,
                _ if ch.is_whitespace() => ends[2] = end,
                _ => {}
            }
        }
        let cut = if limit == rest.len() {
            limit
        } else {
            ends.into_iter().find(|&p| p > 0).unwrap_or(limit)
        };
        let part = &rest[..cut];
        if !part.trim().is_empty() {
            if result.len() == MAX_CHUNKS {
                return Err(invalid());
            }
            result.push(KnowledgeChunk {
                id: KnowledgeChunkId(Uuid::now_v7()),
                content: part.trim().into(),
            });
        }
        if cut == rest.len() {
            break;
        }
        let start = part
            .trim_end()
            .char_indices()
            .rev()
            .nth(OVERLAP - 1)
            .filter(|(p, _)| *p > 0)
            .map_or(cut, |(p, _)| p);
        rest = rest[start..].trim_start();
    }
    Ok(result)
}
