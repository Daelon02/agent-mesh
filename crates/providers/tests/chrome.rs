mod support;

use core_domain::{AppError, AuthChannel, ModelId, ProviderKind};
use futures_util::{SinkExt, StreamExt};
use providers::{
    chrome_cdp::ChromeDiscovery, AgentProvider, CancellationToken, ChatGptChromeProvider,
    ChatRequest, StreamChunk,
};
use serde_json::{json, Value};
use support::{accept, respond, TestResult};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{timeout, Duration},
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

async fn fake_browser(listener: &TcpListener, steps: &[(&str, Value)]) -> TestResult {
    let (socket, line, _) = accept(listener).await?;
    assert!(line.starts_with("GET /json/version "));
    respond(socket, &json!({"webSocketDebuggerUrl":format!("ws://{}/devtools/browser/isolated",listener.local_addr()?)}).to_string()).await?;
    let (socket, line, _) = accept(listener).await?;
    assert!(
        line.starts_with("PUT /json/new?https://chatgpt.com/ "),
        "{line}"
    );
    respond(socket, r#"{"id":"test-tab"}"#).await?;
    let (socket, _) = listener.accept().await?;
    let mut ws = accept_async(socket).await?;
    for (action, value) in steps {
        let msg = ws.next().await.ok_or("missing command")??;
        let command: Value = serde_json::from_str(msg.to_text()?)?;
        assert_eq!(command["method"], "Runtime.evaluate");
        let expression = command["params"]["expression"]
            .as_str()
            .ok_or("missing JS")?;
        assert!(expression.contains(&format!("\"action\":\"{action}\"")));
        if *action == "submit" {
            assert!(expression.contains(r#""model":"selected""#));
            assert!(expression.contains(r#""prompt":"say \"hello\"""#));
        }
        ws.send(Message::Text(r#"{"method":"Page.frameNavigated"}"#.into()))
            .await?;
        let reply = json!({"id":command["id"], "result":{"result":{"value":value}}});
        ws.send(Message::Text(reply.to_string().into())).await?;
    }
    let (socket, line, _) = accept(listener).await?;
    assert!(line.starts_with("GET /json/close/test-tab "));
    respond(socket, "{}").await
}

async fn fixture() -> TestResult<(tempfile::TempDir, TcpListener, ChatGptChromeProvider)> {
    let dir = tempfile::tempdir()?;
    let discovery = ChromeDiscovery::new(dir.path(), ProviderKind::ChatGpt, "fixture")?;
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    tokio::fs::create_dir_all(discovery.profile_dir()).await?;
    tokio::fs::write(
        discovery.profile_dir().join("DevToolsActivePort"),
        format!(
            "{}\n/devtools/browser/isolated\n",
            listener.local_addr()?.port()
        ),
    )
    .await?;
    let provider = ChatGptChromeProvider::new(dir.path(), "fixture")?;
    Ok((dir, listener, provider))
}

fn request() -> ChatRequest {
    let mut request = ChatRequest::new("say \"hello\"");
    request.model = Some(ModelId("selected".into()));
    request
}

#[tokio::test]
async fn discovers_picker_streams_only_new_text_and_binds_thread() -> TestResult {
    let (_dir, listener, provider) = fixture().await?;
    let mock = async {
        fake_browser(
            &listener,
            &[
                ("ready", json!("ready")),
                (
                    "models",
                    json!([
                        {"id":"a","name":"A"},{"id":"selected","name":"B"}
                    ]),
                ),
            ],
        )
        .await?;
        fake_browser(
            &listener,
            &[
                ("ready", json!("ready")),
                ("submit", json!(true)),
                (
                    "snapshot",
                    json!({"change":{"delta":"Hi"},"streaming":true,"finished":false,"thread":"chat-1"}),
                ),
                (
                    "snapshot",
                    json!({"change":{"delta":"!"},"streaming":false,"finished":true,"thread":"chat-1"}),
                ),
            ],
        )
        .await
    };
    let client = async {
        let items = provider.list_models().await?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].auth_channel, AuthChannel::WebSubscription);
        let (tx, mut rx) = mpsc::channel(5);
        let mut req = request();
        req.events = Some(tx);
        let output = provider.stream_reply(req, CancellationToken::new()).await?;
        assert_eq!(output.external_thread_id.as_deref(), Some("chat-1"));
        assert_eq!(output.full_text, "Hi!");
        assert!(matches!(
            rx.recv().await,
            Some(StreamChunk::ExternalThreadBound { .. })
        ));
        for text in ["Hi", "!"] {
            assert_eq!(
                rx.recv().await,
                Some(StreamChunk::Delta { text: text.into() })
            );
        }
        assert_eq!(
            rx.recv().await,
            Some(StreamChunk::Done {
                full_text: "Hi!".into()
            })
        );
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    timeout(Duration::from_secs(8), async {
        tokio::try_join!(mock, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn cancellation_clicks_stop_and_closes_only_the_created_tab() -> TestResult {
    let (_dir, listener, provider) = fixture().await?;
    let steps = [
        ("ready", json!("ready")),
        ("submit", json!(true)),
        (
            "snapshot",
            json!({"change":{"delta":"partial"},"thread":null,"streaming":true,"finished":false}),
        ),
        ("stop", json!(true)),
    ];
    let (tx, mut rx) = mpsc::channel(1);
    let mut req = request();
    req.events = Some(tx);
    let cancel = CancellationToken::new();
    let (mock, reply, ()) = timeout(Duration::from_secs(8), async {
        tokio::join!(
            fake_browser(&listener, &steps),
            provider.stream_reply(req, cancel.child_token()),
            async {
                assert!(matches!(rx.recv().await, Some(StreamChunk::Delta { .. })));
                cancel.cancel();
            }
        )
    })
    .await?;
    mock?;
    assert!(matches!(reply, Err(AppError::Cancelled)));
    Ok(())
}
