use async_trait::async_trait;
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json, Router,
};
use core_domain::*;
use providers::{CancellationToken, ChatRequest, StreamChunk, ToolHost, ToolSpec};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use storage::{InMemorySecretStore, SecretStore};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

const VENDORS: [ApiVendor; 3] = [ApiVendor::OpenAi, ApiVendor::Gemini, ApiVendor::Anthropic];
fn profile(vendor: ApiVendor, base: String) -> ApiServiceConfig {
    ApiServiceConfig {
        id: ApiServiceId(Uuid::from_u128(7)),
        name: "Test".into(),
        vendor,
        base_url: Some(base),
        created_at: 1,
    }
}
#[test]
fn only_secure_clean_destinations() {
    for base in [
        "http://remote.invalid",
        "http://localhost.invalid",
        "http://127.1",
        "http://2130706433",
        "https://id@host",
        "https://host?x=1",
        "https://host/#x",
        "https://host/\n",
        "https://host/sk-ant-test",
        "https://host/%73k-test",
        "http://127.0.0.1@remote",
    ] {
        assert!(profile(ApiVendor::OpenAi, base.into()).validate().is_err());
    }
    for base in [
        "https://example.invalid/prefix",
        "http://127.0.0.1:8888",
        "http://localhost:80",
    ] {
        assert!(profile(ApiVendor::OpenAi, base.into()).validate().is_ok())
    }
}
struct Lookup(AtomicUsize);
#[async_trait]
impl ToolHost for Lookup {
    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "lookup".into(),
            description: "Test".into(),
            schema: json!({"type":"object"}),
        }]
    }
    async fn call(&self, name: &str, args: Value) -> AppResult<Value> {
        assert_eq!(name, "lookup");
        assert_eq!(args, json!({"n":2}));
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"result":"tool-output"}))
    }
}
fn frames(v: ApiVendor) -> (Vec<Value>, Value, Value) {
    match v {
        ApiVendor::OpenAi => (
            vec![
                json!({"type":"response.completed","response":{"output":[{"type":"function_call","call_id":"call","name":"lookup","arguments":"{\"n\":2}"}]}}),
            ],
            json!({"type":"response.output_text.delta","delta":"ok"}),
            json!({"type":"response.completed","response":{"output":[]}}),
        ),
        ApiVendor::Gemini => (
            vec![
                json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{"n":2}}}]},"finishReason":"STOP"}]}),
            ],
            json!({"candidates":[{"content":{"parts":[{"text":"ok"}]}}]}),
            json!({"candidates":[{"finishReason":"STOP"}]}),
        ),
        ApiVendor::Anthropic => (
            vec![
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","name":"lookup","id":"call","input":{}}}),
                json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"n\":2}"}}),
                json!({"type":"message_stop"}),
            ],
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"ok"}}),
            json!({"type":"message_stop"}),
        ),
    }
}
struct Mock {
    vendor: ApiVendor,
    key: String,
    started: Notify,
}
async fn handle(
    State(m): State<Arc<Mock>>,
    uri: Uri,
    method: Method,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    assert!(!uri.to_string().contains(&m.key));
    let (header, value, models, endpoint) = match m.vendor {
        ApiVendor::OpenAi => (
            "authorization",
            format!("Bearer {}", m.key),
            "/v1/models",
            "/v1/responses",
        ),
        ApiVendor::Gemini => (
            "x-goog-api-key",
            m.key.clone(),
            "/v1beta/models",
            "/v1beta/models/alpha:streamGenerateContent?alt=sse",
        ),
        ApiVendor::Anthropic => {
            assert_eq!(h["anthropic-version"], "2023-06-01");
            ("x-api-key", m.key.clone(), "/v1/models", "/v1/messages")
        }
    };
    assert!(h.get(header).is_some_and(|v| v == &value));
    for other in ["authorization", "x-api-key", "x-goog-api-key"] {
        assert_eq!(h.contains_key(other), other == header)
    }
    if method == Method::GET {
        assert_eq!(uri.to_string(), models);
        return Json(match m.vendor{
            ApiVendor::Gemini=>json!({"models":[{"name":"models/alpha","displayName":"Alpha","supportedGenerationMethods":["generateContent"]}]}),
            _=>json!({"data":[{"id":"alpha","display_name":"Alpha"}]})
        }).into_response();
    }
    assert_eq!(method, Method::POST);
    assert_eq!(uri.to_string(), endpoint);
    let data = String::from_utf8_lossy(&body);
    assert!(!data.contains(&m.key));
    for code in [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        if data.contains(code.as_str()) {
            return (code, m.key.clone()).into_response();
        }
    }
    if data.contains("redirect") {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", models)]).into_response();
    }
    if data.contains("wait") {
        m.started.notify_one();
        return std::future::pending().await;
    }
    let (tool, delta, done) = frames(m.vendor);
    let events = if data.contains("echo") {
        let echo = match m.vendor {
            ApiVendor::OpenAi => json!({"type":"response.output_text.delta","delta":m.key}),
            ApiVendor::Gemini => json!({"candidates":[{"content":{"parts":[{"text":m.key}]}}]}),
            ApiVendor::Anthropic => {
                json!({"type":"content_block_delta","delta":{"type":"text_delta","text":m.key}})
            }
        };
        vec![echo, done]
    } else if data.contains("truncated") {
        vec![delta]
    } else {
        for marker in [
            "prior",
            "history",
            "system rules",
            "sample.txt",
            "document-data",
            "image/png",
            "lookup",
        ] {
            assert!(data.contains(marker), "missing {marker}")
        }
        if m.vendor != ApiVendor::Gemini {
            assert!(data.contains("\"stream\":true"))
        }
        if data.contains("tool-output") && !data.contains("endless") {
            vec![delta, done]
        } else {
            tool
        }
    };
    let mut events = events;
    match m.vendor {
        ApiVendor::OpenAi => {
            for event in &mut events {
                if event["type"] == "response.completed" {
                    event["response"]["usage"] = json!({"input_tokens":100,"input_tokens_details":{"cached_tokens":20},"output_tokens":10});
                }
            }
        }
        ApiVendor::Gemini => {
            for event in &mut events {
                event["usageMetadata"] = json!({"promptTokenCount":100,"cachedContentTokenCount":20,"candidatesTokenCount":7,"thoughtsTokenCount":3});
            }
        }
        ApiVendor::Anthropic => {
            events.insert(0,json!({"type":"message_start","message":{"usage":{"input_tokens":80,"cache_read_input_tokens":20,"output_tokens":1}}}));
            events.insert(
                events.len() - 1,
                json!({"type":"message_delta","usage":{"output_tokens":10}}),
            );
        }
    }
    let stream = events
        .iter()
        .map(|v| format!("data: {v}\r\n\r\n"))
        .collect::<String>();
    ([("content-type", "text/event-stream")], stream).into_response()
}

fn request(prompt: &str) -> ChatRequest {
    let mut req = ChatRequest::new(prompt);
    req.model = Some(ModelId("alpha".into()));
    req
}
fn with_tools(prompt: &str, lookup: Arc<Lookup>) -> ChatRequest {
    let mut req = request(prompt);
    req.history.push(("prior".into(), "history".into()));
    req.system_prompt = Some("system rules".into());
    req.tools = Some(lookup);
    for (name, body) in [
        ("sample.txt", AttachmentBody::Text("document-data".into())),
        ("image.png", AttachmentBody::Png(vec![1, 2, 3].into())),
    ] {
        req.attach(&[Attachment {
            preview: AttachmentPreview {
                name: name.into(),
                size: 3,
                thumbnail: None,
            },
            body,
        }])
    }
    req
}
async fn exercise(vendor: ApiVendor) -> AppResult<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let cfg = profile(vendor, format!("http://{}", listener.local_addr()?));
    let mock = Arc::new(Mock {
        vendor,
        key: cfg.id.to_string(),
        started: Notify::new(),
    });
    let router = Router::new().fallback(handle).with_state(mock.clone());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let store = Arc::new(InMemorySecretStore::default());
    assert!(matches!(
        api_services::connect(&cfg, store.clone()).await,
        Err(AppError::Auth(_))
    ));
    store.set_secret(&cfg.secret_key(), &mock.key)?;
    let provider = api_services::connect(&cfg, store).await?;
    assert_eq!(provider.auth_channel(), AuthChannel::ApiKey);
    assert_eq!(provider.provider_kind(), vendor.provider());
    let models = provider.list_models().await?;
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].auth_channel, AuthChannel::ApiKey);
    assert_eq!(models[0].model_id.0, "alpha");
    assert_eq!(models[0].display_name, "Alpha");
    let lookup = Arc::new(Lookup(AtomicUsize::new(0)));
    let mut req = with_tools("start", lookup.clone());
    let (tx, mut rx) = mpsc::channel(12);
    req.events = Some(tx);
    let output = provider.stream_reply(req, CancellationToken::new()).await?;
    assert_eq!(lookup.0.load(Ordering::SeqCst), 1);
    assert_eq!(output.full_text, "ok");
    let usage = output
        .api_usage
        .ok_or_else(|| AppError::NotFound("receipt".into()))?;
    assert_eq!((usage.requests, usage.reported, usage.priced), (2, 2, 0));
    assert_eq!(
        (usage.input_tokens, usage.cached_tokens, usage.output_tokens),
        (200, 40, 20)
    );
    assert!(matches!(rx.recv().await,Some(StreamChunk::Delta{text}) if text=="ok"));
    assert!(matches!(rx.recv().await,Some(StreamChunk::Done{full_text}) if full_text=="ok"));
    assert!(matches!(
        provider
            .stream_reply(request("echo"), CancellationToken::new())
            .await,
        Err(AppError::Provider(_))
    ));
    let mut req = request("truncated");
    let (tx, mut rx) = mpsc::channel(12);
    req.events = Some(tx);
    assert!(matches!(
        provider.stream_reply(req, CancellationToken::new()).await,
        Err(AppError::Provider(_))
    ));
    assert!(matches!(rx.recv().await, Some(StreamChunk::Delta { .. })));
    assert!(rx.recv().await.is_none());
    for code in ["401", "403", "429", "redirect"] {
        let err = provider
            .stream_reply(request(code), CancellationToken::new())
            .await
            .err()
            .ok_or_else(|| AppError::Validation("expected failure".into()))?;
        assert!(!err.to_string().contains(&mock.key));
        match code {
            "401" | "403" => assert!(matches!(err, AppError::Auth(_))),
            "429" => assert!(matches!(err,AppError::Provider(s) if s.contains("quota"))),
            _ => assert!(matches!(err,AppError::Provider(s) if s.contains("307"))),
        }
    }
    let token = CancellationToken::new();
    let stop = async {
        mock.started.notified().await;
        token.cancel()
    };
    let (out, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(provider.stream_reply(request("wait"), token.clone()), stop)
    })
    .await
    .map_err(|_| AppError::Validation("cancel timeout".into()))?;
    assert!(matches!(out, Err(AppError::Cancelled)));
    let repeated = Arc::new(Lookup(AtomicUsize::new(0)));
    assert!(provider
        .stream_reply(
            with_tools("endless", repeated.clone()),
            CancellationToken::new()
        )
        .await
        .is_err());
    assert_eq!(
        repeated.0.load(Ordering::SeqCst),
        providers::MAX_TOOL_ROUNDS
    );
    task.abort();
    Ok(())
}
#[tokio::test]
async fn openai_responses() -> AppResult<()> {
    exercise(VENDORS[0]).await
}
#[tokio::test]
async fn gemini_generate_content() -> AppResult<()> {
    exercise(VENDORS[1]).await
}
#[tokio::test]
async fn anthropic_messages() -> AppResult<()> {
    exercise(VENDORS[2]).await
}
