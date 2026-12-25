use core_domain::{AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind};
use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use std::time::Duration;
use url::{Host, Url};

use crate::{failure, http_client, ChatRequest, StreamOutput};

const MAX_FRAME: usize = 8 * 1024 * 1024;
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

pub(crate) struct Desktop {
    base: Url,
    client: Client,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ModelList {
    Envelope { models: Vec<Model> },
    List(Vec<Model>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Model {
    Id(String),
    Named {
        #[serde(alias = "model_id")]
        id: String,
        #[serde(alias = "name")]
        display_name: Option<String>,
        tier_hint: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
    },
    #[serde(alias = "thread")]
    ExternalThreadBound {
        #[serde(alias = "conversation_id")]
        external_thread_id: String,
    },
    Delta {
        text: String,
    },
    Done {
        full_text: Option<String>,
    },
    Error,
}

fn checked(response: reqwest::Result<Response>) -> AppResult<Response> {
    let response = response.map_err(|_| failure("desktop bridge unavailable"))?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err(AppError::Auth("desktop login required".into()))
        }
        status if status.is_success() => Ok(response),
        status => {
            tracing::warn!(status = status.as_u16(), "Desktop bridge rejected request");
            Err(failure(&format!(
                "desktop bridge returned HTTP {}",
                status.as_u16()
            )))
        }
    }
}

impl Desktop {
    pub(crate) fn new(endpoint: &str) -> AppResult<Self> {
        let mut base =
            Url::parse(endpoint).map_err(|_| AppError::Validation("invalid desktop URL".into()))?;
        let local = match base.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => true,
            _ => false,
        };
        if !local
            || base.scheme() != "http"
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || endpoint.contains(char::is_control)
        {
            return Err(AppError::Validation(
                "expected loopback HTTP URL without credentials, query or fragment".into(),
            ));
        }
        if !base.path().ends_with('/') {
            base.path_segments_mut()
                .map_err(|_| failure("invalid bridge path"))?
                .push("");
        }
        Ok(Self {
            base,
            client: http_client()?,
        })
    }

    fn route(&self, path: &str) -> AppResult<Url> {
        self.base
            .join(path)
            .map_err(|_| failure("invalid bridge route"))
    }

    pub(crate) async fn usage(&self) -> AppResult<crate::usage::Usage> {
        let mut response = checked(
            self.client
                .get(self.route("usage")?)
                .timeout(Duration::from_secs(10))
                .send()
                .await,
        )?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("Cannot read limits"))?
        {
            if bytes.len() + chunk.len() > 256 * 1024 {
                return Err(failure("Quota response too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(crate::usage::Usage::from_json(
            &serde_json::from_slice(&bytes).map_err(|_| failure("Invalid quota response"))?,
        ))
    }

    pub(crate) async fn models(&self, kind: ProviderKind) -> AppResult<Vec<ModelDescriptor>> {
        let mut response = checked(
            self.client
                .get(self.route("models")?)
                .timeout(Duration::from_secs(10))
                .send()
                .await,
        )?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| failure("model read failed"))?
        {
            if bytes.len() + chunk.len() > MAX_FRAME {
                return Err(failure("model list too large"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let (ModelList::Envelope { models } | ModelList::List(models)) =
            serde_json::from_slice(&bytes).map_err(|_| failure("invalid desktop model list"))?;
        models
            .into_iter()
            .map(|model| {
                let (id, label, tier_hint) = match model {
                    Model::Id(id) => (id, None, None),
                    Model::Named {
                        id,
                        display_name,
                        tier_hint,
                    } => (id, display_name, tier_hint),
                };
                if id.trim().is_empty() {
                    return Err(failure("missing model ID"));
                }
                Ok(ModelDescriptor {
                    provider_kind: kind,
                    auth_channel: AuthChannel::LocalDesktop,
                    display_name: label.unwrap_or_else(|| id.to_owned()),
                    model_id: ModelId(id),
                    tier_hint,
                })
            })
            .collect()
    }

    pub(crate) async fn reply(&self, request: &ChatRequest) -> AppResult<StreamOutput> {
        let mut url = self.route("conversations")?;
        if let Some(id) = &request.external_thread_id {
            url.path_segments_mut()
                .map_err(|_| failure("invalid bridge path"))?
                .push(id)
                .push("messages");
        }
        let mut body =
            serde_json::to_value(request).map_err(|_| failure("Invalid bridge request"))?;
        if let Some(host) = &request.tools {
            body["tools"]=serde_json::json!(host.tools().iter().map(|t|serde_json::json!({"name":t.name,"description":t.description,"inputSchema":t.schema})).collect::<Vec<_>>());
        }
        let mut output = StreamOutput::start(request);
        'turn: for round in 0..=crate::MAX_TOOL_ROUNDS {
            let mut response = checked(
                self.client
                    .post(url.clone())
                    .header("Accept", "application/x-ndjson, text/event-stream")
                    .json(&body)
                    .send()
                    .await,
            )?;

            let mut line = Vec::new();
            // HTTP chunks may split a UTF-8 character, or contain many records.
            loop {
                let data = response
                    .chunk()
                    .await
                    .map_err(|_| failure("desktop stream interrupted"))?;
                let bytes = data.as_deref().unwrap_or(b"\n");
                for part in bytes.split_inclusive(|&b| b == b'\n') {
                    if line.len() + part.len() > MAX_FRAME {
                        return Err(failure("oversized stream frame"));
                    }
                    line.extend_from_slice(part);
                    if part.last() != Some(&b'\n') {
                        continue;
                    }
                    let event = parse_line(&line)?;
                    line.clear();
                    match event {
                        None => continue,
                        Some(Frame::ExternalThreadBound { external_thread_id }) => {
                            output.bind(request, external_thread_id).await?
                        }
                        Some(Frame::Delta { text }) => {
                            if output.full_text.len() + text.len() > MAX_RESPONSE {
                                return Err(failure("reply too large"));
                            }
                            output.delta(request, text).await?;
                        }
                        Some(Frame::Done { full_text }) => {
                            if let Some(text) = full_text {
                                output.full_text = text;
                            }
                            if output.external_thread_id.is_none() {
                                return Err(failure("desktop bridge did not bind a thread"));
                            }
                            return output.finish(request).await;
                        }
                        Some(Frame::ToolCall {
                            id,
                            name,
                            arguments,
                        }) => {
                            if round >= crate::MAX_TOOL_ROUNDS {
                                return Err(failure("MCP tool round limit reached"));
                            }
                            let host = request
                                .tools
                                .as_deref()
                                .ok_or_else(|| failure("Unexpected tool request"))?;
                            let result = host.call(&name, arguments).await?;
                            let mut results = body["tool_results"].take();
                            if !results.is_array() {
                                results = serde_json::json!([])
                            }
                            if let Some(items) = results.as_array_mut() {
                                items.push(serde_json::json!({"id":id,"result":result}));
                            }
                            body["tool_results"] = results;
                            body["external_thread_id"] =
                                serde_json::json!(output.external_thread_id);
                            continue 'turn;
                        }
                        Some(Frame::Error) => return Err(failure("desktop generation failed")),
                    }
                }
                if data.is_none() {
                    return Err(failure("desktop stream ended before done"));
                }
            }
        }
        Err(failure("MCP tool round limit reached"))
    }
}

fn parse_line(line: &[u8]) -> AppResult<Option<Frame>> {
    let line = std::str::from_utf8(line)
        .map_err(|_| failure("invalid stream encoding"))?
        .trim();
    if line.is_empty()
        || [":", "event:", "id:", "retry:"]
            .iter()
            .any(|p| line.starts_with(p))
    {
        return Ok(None);
    }
    let payload = line.strip_prefix("data:").unwrap_or(line).trim();
    if payload == "[DONE]" {
        return Ok(Some(Frame::Done { full_text: None }));
    }
    serde_json::from_str(payload)
        .map(Some)
        .map_err(|_| failure("invalid desktop event"))
}
