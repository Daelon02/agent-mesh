use super::{failure, AppError, AppResult, ChatRequest, Response, StreamOutput, WireProtocol};
use serde_json::{json, Value};
use url::Url;
use WireProtocol::*;

pub(super) fn payload(
    protocol: WireProtocol,
    request: &ChatRequest,
    api: impl Fn(&str) -> AppResult<Url>,
) -> AppResult<(Url, Value)> {
    let model = &request
        .model
        .as_ref()
        .ok_or_else(|| AppError::Validation("Refresh models and select one first".into()))?
        .0;
    let turn = |role: &str, content: &str| {
        if protocol == GeminiGenerateContent {
            json!({"role":if role=="assistant"{"model"}else{role},"parts":[{"text":content}]})
        } else {
            json!({"role":role,"content":content})
        }
    };
    let mut turns = Vec::new();
    if protocol == OpenAiChatCompletions {
        if let Some(system) = &request.system_prompt {
            turns.push(turn("system", system));
        }
    }
    for (question, answer) in &request.history {
        if !question.is_empty() {
            turns.push(turn("user", question));
        }
        if !answer.is_empty() {
            turns.push(turn("assistant", answer));
        }
    }
    // Only the stable prefix is cached. New input and later tool results stay volatile.
    if protocol == AnthropicMessages {
        if let Some(last) = turns.last_mut() {
            let text = last["content"].take();
            last["content"] =
                json!([{"type":"text","text":text,"cache_control":{"type":"ephemeral"}}]);
        }
    }
    if request.images.is_empty() {
        turns.push(turn("user", &request.prompt));
    } else if protocol == AnthropicMessages {
        turns.push(json!({"role":"user","content":request.anthropic_content(&request.prompt)}));
    } else {
        let mut parts = vec![match protocol {
            GeminiGenerateContent => json!({"text":request.prompt}),
            OpenAiResponses => json!({"type":"input_text","text":request.prompt}),
            _ => json!({"type":"text","text":request.prompt}),
        }];
        for image in &request.images {
            let url = || format!("data:{};base64,{}", image.media_type, image.data);
            parts.push(match protocol {
                GeminiGenerateContent => {
                    json!({"inlineData":{"mimeType":image.media_type,"data":image.data}})
                }
                OpenAiResponses => json!({"type":"input_image","image_url":url()}),
                _ => json!({"type":"image_url","image_url":{"url":url()}}),
            });
        }
        turns.push(if protocol == GeminiGenerateContent {
            json!({"role":"user","parts":parts})
        } else {
            json!({"role":"user","content":parts})
        });
    }
    let (url, mut body) = match protocol {
        OpenAiResponses => (
            api("responses")?,
            json!({"model":model,"input":turns,"stream":true,"store":false}),
        ),
        OpenAiChatCompletions => (
            api("chat/completions")?,
            json!({"model":model,"messages":turns,"stream":true}),
        ),
        GeminiGenerateContent => {
            let id = model.strip_prefix("models/").unwrap_or(model);
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(failure("Invalid Gemini model name"));
            }
            let mut url = api(&format!("models/{id}:streamGenerateContent"))?;
            url.query_pairs_mut().append_pair("alt", "sse");
            (url, json!({"contents":turns}))
        }
        AnthropicMessages => (
            api("messages")?,
            json!({"model":model,"messages":turns,"stream":true,"max_tokens":4096}),
        ),
    };
    if let Some(system) = &request.system_prompt {
        match protocol {
            GeminiGenerateContent => body["systemInstruction"] = json!({"parts":[{"text":system}]}),
            AnthropicMessages => {
                if !system.trim().is_empty() {
                    body["system"] =
                        json!([{"type":"text","text":system,"cache_control":{"type":"ephemeral"}}]);
                }
            }
            OpenAiResponses => body["instructions"] = json!(system),
            OpenAiChatCompletions => {}
        }
    }
    Ok((url, body))
}

const MAX_EVENT: usize = 8 * 1024 * 1024;
const MAX_TEXT: usize = 32 * 1024 * 1024;
#[derive(Default)]
struct Event {
    name: String,
    data: Vec<u8>,
}
impl Event {
    fn line(&mut self, line: &[u8]) -> AppResult<()> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if let Some(data) = line.strip_prefix(b"data:") {
            if self.data.len() + data.len() >= MAX_EVENT {
                return Err(failure("SSE event too large"));
            }
            if !self.data.is_empty() {
                self.data.push(b'\n');
            }
            self.data
                .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
        } else if let Some(name) = line.strip_prefix(b"event:") {
            self.name = std::str::from_utf8(name)
                .map_err(|_| failure("Invalid event type"))?
                .trim()
                .into();
        }
        Ok(())
    }
    async fn emit(
        &self,
        protocol: WireProtocol,
        req: &ChatRequest,
        out: &mut StreamOutput,
        calls: &mut super::tools::Calls,
        usage: &mut Value,
    ) -> AppResult<bool> {
        if self.data.is_empty() {
            return Ok(false);
        }
        if self.data == b"[DONE]" {
            return Ok(protocol == OpenAiChatCompletions);
        }
        let v: Value =
            serde_json::from_slice(&self.data).map_err(|_| failure("Invalid SSE event"))?;
        let kind = v["type"].as_str().unwrap_or(&self.name);
        if !v["error"].is_null()
            || matches!(kind, "response.failed" | "response.incomplete" | "error")
        {
            return Err(failure("Generation failed"));
        }
        // Usage snapshots are cumulative within a single HTTP request.
        // Claude splits input/cache counters and final output across events.
        let snapshot = match protocol {
            OpenAiResponses if kind == "response.completed" => &v["response"]["usage"],
            GeminiGenerateContent => &v["usageMetadata"],
            AnthropicMessages if kind == "message_start" => &v["message"]["usage"],
            AnthropicMessages if kind == "message_delta" => &v["usage"],
            _ => &Value::Null,
        };
        if let Some(fields) = snapshot.as_object() {
            for (key, count) in fields {
                if !count.is_null() {
                    usage[key] = count.clone();
                }
            }
        }
        if req.tools.is_some() {
            calls.observe(protocol, kind, &v)?;
        }
        let mut delta = String::new();
        let done = match protocol {
            OpenAiResponses => {
                use crate::ReplyStage;
                let stage = match kind {
                    "response.queued" => Some(ReplyStage::Queued),
                    "response.created" | "response.in_progress" => Some(ReplyStage::Waiting),
                    "response.output_item.added" if v["item"]["type"] == "reasoning" => {
                        Some(ReplyStage::Thinking)
                    }
                    "response.web_search_call.searching" => Some(ReplyStage::Searching),
                    "response.web_search_call.completed" => Some(ReplyStage::Waiting),
                    _ => None,
                };
                if let Some(stage) = stage {
                    req.progress(stage).await?;
                }
                if kind == "response.output_text.delta" {
                    delta.push_str(v["delta"].as_str().unwrap_or_default());
                }
                if kind == "response.completed" {
                    let mut full = String::new();
                    for item in v["response"]["output"].as_array().into_iter().flatten() {
                        for part in item["content"].as_array().into_iter().flatten() {
                            if part["type"] == "output_text" {
                                full.push_str(part["text"].as_str().unwrap_or_default());
                            }
                        }
                    }
                    if !full.is_empty() {
                        out.full_text = full;
                    }
                    true
                } else {
                    false
                }
            }
            OpenAiChatCompletions => {
                let choice = &v["choices"][0];
                delta.push_str(choice["delta"]["content"].as_str().unwrap_or_default());
                if matches!(
                    choice["finish_reason"].as_str(),
                    Some("length" | "content_filter")
                ) {
                    return Err(failure("Incomplete completion"));
                }
                choice["finish_reason"] == "stop" || choice["finish_reason"] == "tool_calls"
            }
            GeminiGenerateContent => {
                let candidate = &v["candidates"][0];
                for part in candidate["content"]["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if part["thought"] != true {
                        delta.push_str(part["text"].as_str().unwrap_or_default());
                    }
                }
                match candidate["finishReason"].as_str() {
                    Some("STOP") => true,
                    None => false,
                    _ => return Err(failure("Incomplete Gemini reply")),
                }
            }
            AnthropicMessages => {
                if kind == "content_block_delta" && v["delta"]["type"] == "text_delta" {
                    delta.push_str(v["delta"]["text"].as_str().unwrap_or_default());
                }
                if kind == "message_delta" && v["delta"]["stop_reason"] == "max_tokens" {
                    return Err(failure("Incomplete Claude reply"));
                }
                kind == "message_stop"
            }
        };
        if out.full_text.len() + delta.len() > MAX_TEXT {
            return Err(failure("Reply too large"));
        }
        if !delta.is_empty() {
            out.delta(req, delta).await?;
        }
        Ok(done)
    }
}

pub(super) async fn read(
    protocol: WireProtocol,
    req: &ChatRequest,
    mut response: Response,
    calls: &mut super::tools::Calls,
    usage: &mut Value,
) -> AppResult<StreamOutput> {
    let mut out = StreamOutput::start(req);
    let mut line = Vec::new();
    let mut event = Event::default();
    let mut remaining = 64 * 1024 * 1024usize;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failure("SSE read failed"))?
    {
        remaining = remaining
            .checked_sub(chunk.len())
            .ok_or_else(|| failure("SSE stream too large"))?;
        for piece in chunk.split_inclusive(|b| *b == b'\n') {
            if line.len() + piece.len() > MAX_EVENT {
                return Err(failure("SSE line too large"));
            }
            line.extend_from_slice(piece);
            let Some(raw) = line.strip_suffix(b"\n") else {
                continue;
            };
            if raw.is_empty() || raw == b"\r" {
                if event.emit(protocol, req, &mut out, calls, usage).await? {
                    return Ok(out);
                }
                event = Event::default();
            } else {
                event.line(raw)?;
            }
            line.clear();
        }
    }
    Err(failure("Stream ended before completion"))
}
