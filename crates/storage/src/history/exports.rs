use super::*;
use serde::{
    de::{value::MapAccessDeserializer, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    fmt,
    fs::File,
    io::{BufReader, Read},
};

const MAX_JSON: u64 = 512 * 1024 * 1024;
const BAD_JSON: &str = "Invalid conversations JSON or history too large. Select a smaller export.";
fn conversation_file(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    name.strip_prefix("conversations")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|suffix| {
            suffix
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
        })
}

pub(super) fn read(source: Source, paths: Vec<PathBuf>) -> AppResult<Archive> {
    let mut archive = Archive::new(source);
    let mut remaining = MAX_JSON;
    for path in paths {
        let f = File::open(&path)?;
        if !f.metadata()?.is_file() {
            return Err(invalid("Choose a regular file."));
        }
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("zip"))
        {
            let bad_zip =
                |_| invalid("Cannot read export ZIP. Try the extracted conversations JSON.");
            let mut zip = zip::ZipArchive::new(f).map_err(bad_zip)?;
            for index in 0..zip.len() {
                let entry = zip.by_index_raw(index).map_err(bad_zip)?;
                if !conversation_file(&entry.name().map_err(bad_zip)?) {
                    continue;
                }
                drop(entry);
                let entry = zip.by_index(index).map_err(bad_zip)?;
                parse(&mut archive, entry, &mut remaining)?;
            }
        } else {
            parse(&mut archive, f, &mut remaining)?;
        }
    }
    archive.finish()
}

fn parse(archive: &mut Archive, reader: impl Read, remaining: &mut u64) -> AppResult<()> {
    // Stream a single conversation at a time. Never extract arbitrary ZIP paths.
    let mut limited = reader.take(*remaining + 1);
    let mut reader = BufReader::new(&mut limited);
    use std::io::BufRead;
    if reader.fill_buf()?.starts_with(&[0xef, 0xbb, 0xbf]) {
        reader.consume(3);
    }
    let mut de = serde_json::Deserializer::from_reader(reader);
    de.deserialize_any(Records(archive))
        .map_err(|_| invalid(BAD_JSON))?;
    de.end().map_err(|_| invalid(BAD_JSON))?;
    drop(de);
    *remaining = limited
        .limit()
        .checked_sub(1)
        .ok_or_else(|| invalid(BAD_JSON))?;
    Ok(())
}

struct Records<'a>(&'a mut Archive);
impl Records<'_> {
    fn append(&mut self, chat: Value) -> AppResult<()> {
        let archive = &mut self.0;
        let (id, name, entries) = match archive.source {
            Source::ChatGpt => (
                chat["conversation_id"]
                    .as_str()
                    .or_else(|| chat["id"].as_str()),
                chat["title"].as_str(),
                chatgpt(&chat),
            ),
            Source::Claude => (chat["uuid"].as_str(), chat["name"].as_str(), claude(&chat)),
            Source::Antigravity => return Err(invalid(BAD_JSON)),
        };
        archive.push(
            id.unwrap_or_default(),
            name.unwrap_or_default(),
            archive.source.label(),
            [
                &chat["project"]["name"],
                &chat["project_name"],
                &chat["workspace_name"],
                &chat["cwd"],
            ]
            .into_iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty())),
            entries,
        )
    }
}
impl<'de> Visitor<'de> for Records<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("conversation list")
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        while let Some(chat) = seq.next_element::<Value>()? {
            self.append(chat).map_err(serde::de::Error::custom)?;
        }
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(mut self, map: A) -> Result<(), A::Error> {
        let mut chat = Value::deserialize(MapAccessDeserializer::new(map))?;
        if let Some(chats) = chat["conversations"].as_array_mut() {
            for child in chats.drain(..) {
                self.append(child).map_err(serde::de::Error::custom)?;
            }
            Ok(())
        } else {
            self.append(chat).map_err(serde::de::Error::custom)
        }
    }
}

// Walk only the visible branch, never combine alternate regenerations.
fn branch<'a>(
    mut key: &'a str,
    lookup: impl Fn(&str) -> Option<&'a Value>,
    parent: &str,
) -> Vec<&'a Value> {
    let mut seen = HashSet::new();
    let mut nodes = Vec::new();
    while let Some(node) = lookup(key) {
        if !seen.insert(key) {
            return vec![];
        }
        nodes.push(node);
        let Some(next) = node[parent].as_str() else {
            break;
        };
        key = next;
    }
    nodes.reverse();
    nodes
}
fn chatgpt(chat: &Value) -> Vec<Entry> {
    let Some(map) = chat["mapping"].as_object() else {
        return vec![];
    };
    let leaf = chat["current_node"].as_str().or_else(|| {
        map.iter()
            .filter(|(_, n)| n["children"].as_array().is_none_or(Vec::is_empty))
            .max_by_key(|(_, n)| seconds(&n["message"]["create_time"]))
            .map(|(key, _)| key.as_str())
    });
    let Some(leaf) = leaf else { return vec![] };
    branch(leaf, |key| map.get(key), "parent")
        .into_iter()
        .filter_map(|node| {
            let msg = &node["message"];
            if msg["metadata"]["is_visually_hidden_from_conversation"] == true
                || msg["recipient"].as_str().is_some_and(|s| s != "all")
                || msg["channel"].as_str().is_some_and(|s| s != "final")
                || !matches!(
                    msg["content"]["content_type"].as_str(),
                    Some("text" | "multimodal_text") | None
                )
            {
                return None;
            }
            let role = match msg["author"]["role"].as_str()? {
                "user" => MessageRole::User,
                "assistant" => MessageRole::Assistant,
                _ => return None,
            };
            let text = msg["content"]["parts"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            Entry::new(role, text, seconds(&msg["create_time"]))
        })
        .collect()
}
fn seconds(v: &Value) -> Option<i64> {
    v.as_f64().map(|s| (s * 1000.) as i64)
}

fn claude(chat: &Value) -> Vec<Entry> {
    let Some(messages) = chat["chat_messages"].as_array() else {
        return vec![];
    };
    let by_id: HashMap<_, _> = messages
        .iter()
        .filter_map(|m| Some((m["uuid"].as_str()?, m)))
        .collect();
    let ordered = match chat["current_leaf_message_uuid"]
        .as_str()
        .or_else(|| chat["current_leaf_uuid"].as_str())
    {
        Some(leaf)
            if by_id.contains_key(leaf)
                && messages
                    .iter()
                    .any(|m| m["parent_message_uuid"].is_string()) =>
        {
            branch(leaf, |key| by_id.get(key).copied(), "parent_message_uuid")
        }
        _ => messages.iter().collect(),
    };
    ordered
        .into_iter()
        .filter_map(|msg| {
            let role = match msg["sender"].as_str()? {
                "human" | "user" => MessageRole::User,
                "assistant" => MessageRole::Assistant,
                _ => return None,
            };
            let text = match msg["content"].as_array().filter(|parts| !parts.is_empty()) {
                Some(parts) => parts
                    .iter()
                    .filter(|p| p["type"] == "text")
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                None => msg["text"].as_str()?.into(),
            };
            let at = msg["created_at"]
                .as_str()
                .and_then(|s| {
                    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                        .ok()
                })
                .map(|d| (d.unix_timestamp_nanos() / 1_000_000) as i64);
            Entry::new(role, text, at)
        })
        .collect()
}
