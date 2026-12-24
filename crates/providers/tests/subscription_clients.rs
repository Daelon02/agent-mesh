//! The test executable doubles as an offline native stdio peer for both clients.
//! No browser, user configuration, API calls, or real credentials.
use core_domain::*;
use providers::{
    subscription::SubscriptionProvider, AgentProvider, CancellationToken, ChatRequest,
    ProviderHealth, StreamChunk,
};
use serde_json::{json, Value};
use std::{
    env,
    io::{self, BufRead, Write},
    time::Duration,
};
use tokio::{sync::mpsc, time::timeout};
use uuid::Uuid;
type TestResult = Result<(), Box<dyn std::error::Error>>;
const SESSION: &str = "01929e6c-e704-7de0-b3c9-710633541be2";

fn emit(value: Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}

fn peer(args: &[String]) -> TestResult {
    let has = |name: &str| args.iter().any(|s| s == name);
    assert!(!has("--console") && !has("--dangerously-skip-permissions"));
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none() && env::var_os("GEMINI_API_KEY").is_none());
    if has("status") || has("--status") || has("usage") {
        assert!(!std::path::Path::new("no-preflight").exists());
    }
    if has("auth") {
        if has("status") {
            let method = if std::path::Path::new("paid").exists() {
                "api_key"
            } else {
                "claude.ai"
            };
            emit(
                json!({"loggedIn":true,"authMethod":method,"subscriptionType":"max","apiProvider":"firstParty"}),
            )?;
        } else {
            assert!(has("login"));
            std::fs::write("connected", [])?;
        }
        return Ok(());
    }
    if has("login") {
        assert!(has("--status"));
        return Ok(());
    }
    if has("usage") {
        let output = if std::path::Path::new("paid").exists() {
            "Gemini API key"
        } else {
            "Gemini Pro    5 hours    80%"
        };
        writeln!(io::stdout(), "{output}")?;
        return Ok(());
    }
    if has("acp") {
        assert!(has("--sandbox") && args.iter().any(|s| s.contains("\"useG1Credits\":false")));
        let mut selected = false;
        let mut waiting = false;
        for line in io::stdin().lock().lines() {
            let msg: Value = serde_json::from_str(&line?)?;
            let p = &msg["params"];
            let opts = json!([{"id":"model","currentValue":"gemini-test","options":[{"value":"gemini-test","name":"Gemini Test"},{"value":"unrelated","name":"Other"}]}]);
            let result = match msg["method"].as_str() {
                Some("initialize") => {
                    json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true}},"authMethods":[{"id":"oauth-personal"}]})
                }
                Some("authenticate") => {
                    assert_eq!(p["methodId"], "oauth-personal");
                    std::fs::write("connected", [])?;
                    json!({})
                }
                Some("session/new" | "session/load") => {
                    if msg["method"] == "session/load" {
                        assert_eq!(p["sessionId"], SESSION);
                        emit(update("old", "agent_message_chunk"))?;
                    }
                    let mut options = opts;
                    options[0]["currentValue"] = json!("unrelated");
                    json!({"sessionId":SESSION,"configOptions":options})
                }
                Some("session/set_config_option") => {
                    assert_eq!(p["value"], "gemini-test");
                    selected = true;
                    json!({"configOptions":opts})
                }
                Some("session/prompt") => {
                    assert!(selected);
                    assert_eq!(p["sessionId"], SESSION);
                    let prompt = p["prompt"][0]["text"].as_str().ok_or("Missing prompt")?;
                    if prompt.contains("first") {
                        assert_eq!(p["prompt"][1]["type"], "image");
                        assert_eq!(p["prompt"][1]["mimeType"], "image/png");
                        assert_eq!(p["prompt"][1]["data"], "iVBORw0KGgo=");
                    }
                    assert_eq!(prompt.contains("Imported answer"), prompt.contains("first"));
                    waiting = p["prompt"][0]["text"]
                        .as_str()
                        .is_some_and(|s| s.contains("cancel-me"));
                    emit(update("secret reasoning", "agent_thought_chunk"))?;
                    emit(
                        json!({"jsonrpc":"2.0","method":"session/request_permission","id":45,"params":{}}),
                    )?;
                    continue;
                }
                None if msg["id"] == 45 => {
                    assert_eq!(msg["result"]["outcome"]["outcome"], "cancelled");
                    emit(update("Hello", "agent_message_chunk"))?;
                    if !waiting {
                        emit(json!({"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}))?;
                    }
                    continue;
                }
                Some("session/cancel") => {
                    std::fs::write("cancelled", [])?;
                    return Ok(());
                }
                _ => return Err("Unexpected ACP command".into()),
            };
            emit(json!({"jsonrpc":"2.0","id":msg["id"],"result":result}))?;
        }
    } else {
        assert!(has("--print") && has("--tools") && has("") && has("--include-partial-messages"));
        if has("--resume") {
            assert!(has(SESSION));
        }
        let mut selected = false;
        for line in io::stdin().lock().lines() {
            let msg: Value = serde_json::from_str(&line?)?;
            if msg["type"] == "control_request" {
                let response = match msg["request"]["subtype"].as_str() {
                    Some("initialize") => {
                        json!({"models":[{"value":"sonnet","displayName":"Sonnet"}],"account":{"apiProvider":"firstParty"}})
                    }
                    Some("set_model") => {
                        assert_eq!(msg["request"]["model"], "sonnet");
                        selected = true;
                        json!({})
                    }
                    _ => return Err("Unexpected Claude command".into()),
                };
                emit(
                    json!({"type":"control_response","response":{"subtype":"success","request_id":msg["request_id"],"response":response}}),
                )?;
                continue;
            }
            assert!(selected && msg["type"] == "user");
            let parts = &msg["message"]["content"];
            let user = parts
                .as_str()
                .or_else(|| parts[0]["text"].as_str())
                .ok_or("Missing text")?;
            if user.contains("first") {
                assert_eq!(parts[1]["type"], "image");
                assert_eq!(parts[1]["source"]["media_type"], "image/png");
                assert_eq!(parts[1]["source"]["data"], "iVBORw0KGgo=");
            }
            assert_eq!(user.contains("second"), has("--resume"));
            assert_eq!(user.contains("Imported answer"), user.contains("first"));
            emit(
                json!({"type":"system","subtype":"init","session_id":SESSION,"apiKeySource":"none"}),
            )?;
            emit(
                json!({"type":"rate_limit_event","rate_limit_info":{"rateLimitType":"five_hour","utilization":0.25}}),
            )?;
            emit(json!({"type":"system","subtype":"status","status":"compacting"}))?;
            emit(
                json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello"}}}),
            )?;
            if user.contains("cancel-me") {
                std::thread::sleep(Duration::from_secs(8));
            }
            emit(
                json!({"type":"result","subtype":"success","session_id":SESSION,"is_error":false,"result":"Hello!"}),
            )?;
        }
    }
    Ok(())
}
fn update(text: &str, kind: &str) -> Value {
    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":SESSION,"update":{"sessionUpdate":kind,"content":{"type":"text","text":text}}}})
}

async fn check(kind: ProviderKind) -> TestResult {
    let root = tempfile::tempdir()?;
    let id = AgentId(Uuid::new_v4());
    let bin = env::current_exe()?;
    let checks = std::sync::Arc::new(providers::subscription::SubscriptionChecks::default());
    let resolve = || {
        SubscriptionProvider::new(root.path(), id, kind)
            .map(|p| p.with_executable(&bin).with_checks(checks.clone()))
    };
    let provider = resolve()?;
    let google = kind == ProviderKind::Gemini;
    let dir = root
        .path()
        .join("clients")
        .join(if google { "agy" } else { "claude" })
        .join(id.to_string());
    provider.open_login_browser().await?;
    assert!(dir.join("connected").is_file());
    assert_eq!(provider.health().await, ProviderHealth::Ready);
    let models = provider.list_models().await?;
    assert_eq!(models.len(), 1);
    std::fs::write(dir.join("no-preflight"), [])?;
    let mut thread = None;
    for text in ["first", "second", "cancel-me"] {
        // Like the registry, construct a fresh provider for each turn.
        let provider = resolve()?;
        let mut req = ChatRequest::new(text);
        if text == "first" {
            req.attach(&[Attachment {
                preview: AttachmentPreview {
                    name: "demo.png".into(),
                    size: 8,
                    thumbnail: None,
                },
                body: AttachmentBody::Png(b"\x89PNG\r\n\x1a\n".as_slice().into()),
            }]);
        }
        if text != "cancel-me" {
            req.history
                .push(("An earlier question".into(), "Imported answer".into()));
        }
        req.model = Some(models[0].model_id.clone());
        req.external_thread_id = if text == "cancel-me" {
            None
        } else {
            thread.clone()
        };
        let (tx, mut rx) = mpsc::channel(1);
        req.events = Some(tx);
        let token = CancellationToken::new();
        let feed = async {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                if matches!(event, StreamChunk::Delta { .. }) && text == "cancel-me" {
                    token.cancel();
                }
                events.push(event);
            }
            events
        };
        let (output, events) = tokio::join!(provider.stream_reply(req, token.clone()), feed);
        if text == "cancel-me" {
            assert!(matches!(output, Err(AppError::Cancelled)));
            if google {
                assert!(dir.join("cancelled").exists());
            }
            continue;
        }
        let out = output?;
        assert_eq!(out.full_text, if google { "Hello" } else { "Hello!" });
        use providers::ReplyStage::*;
        let stages: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                StreamChunk::Progress { stage } => Some(*stage),
                _ => None,
            })
            .collect();
        assert_eq!(
            stages,
            [
                OpeningSession,
                Waiting,
                if google { Thinking } else { Compacting }
            ]
        );
        assert_eq!(
            events.len() - stages.len(),
            if text == "first" { 3 } else { 2 }
        );
        assert!(
            matches!(events.last(),Some(StreamChunk::Done{full_text}) if *full_text==out.full_text)
        );
        thread = out.external_thread_id;
        assert_eq!(thread.as_deref(), Some(SESSION));
    }
    std::fs::remove_file(dir.join("no-preflight"))?;
    let report = resolve()?.usage().await?;
    assert_eq!(
        report.limits[0].left,
        providers::usage::Remaining::Percent(if google { 80. } else { 75. })
    );
    std::fs::write(dir.join("paid"), [])?;
    assert_eq!(provider.health().await, ProviderHealth::AwaitingManualLogin);
    assert!(matches!(
        provider
            .stream_reply(ChatRequest::new("blocked"), CancellationToken::new())
            .await,
        Err(AppError::Auth(_))
    ));
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> TestResult {
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        .iter()
        .any(|s| matches!(s.as_str(), "acp" | "auth" | "login" | "usage" | "--print"))
    {
        return peer(&args);
    }
    for kind in [ProviderKind::Gemini, ProviderKind::ClaudeDesktop] {
        timeout(Duration::from_secs(20), check(kind)).await??;
        eprintln!("{kind:?} native protocol test passed");
    }
    Ok(())
}
