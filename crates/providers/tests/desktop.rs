mod support;

use core_domain::{AppError, AuthChannel, AuthMode, ModelId, ProviderKind, SessionState};
use providers::{
    AgentProvider, AntigravityProvider, CancellationToken, ChatRequest, ClaudeDesktopProvider,
    ClaudeTransport, StreamChunk,
};
use serde_json::Value;
use support::{accept, respond, TestResult};
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::mpsc,
    time::{timeout, Duration},
};

const STREAM: &[u8] =
    b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/x-ndjson\r\n\r\n";

#[tokio::test]
async fn lists_models_binds_and_continues_streaming_threads() -> TestResult {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let provider = AntigravityProvider::new(&AuthMode::LocalDesktop {
        endpoint: Some(format!("http://{}/local", listener.local_addr()?)),
        session: SessionState::Ready,
    })?;
    assert_eq!(provider.provider_kind(), ProviderKind::Antigravity);
    assert_eq!(provider.auth_channel(), AuthChannel::LocalDesktop);
    let server = tokio::spawn(async move {
        let (socket, line, _) = accept(&listener).await?;
        assert!(line.starts_with("GET /local/models "));
        respond(
            socket,
            r#"{"models":["first",{"id":"second","display_name":"Second","tier_hint":"pro"}]}"#,
        )
        .await?;
        let (mut socket, line, body) = accept(&listener).await?;
        assert!(line.starts_with("POST /local/conversations "));
        let body: Value = serde_json::from_str(&body)?;
        assert_eq!(body["model"], "second");
        assert_eq!(body["prompt"], "питання");
        assert!(body.get("events").is_none());
        socket.write_all(STREAM).await?;
        let records = "{\"type\":\"external_thread_bound\",\"external_thread_id\":\"abc-42\"}\r\n{\"type\":\"delta\",\"text\":\"ї\"}\n{\"type\":\"delta\",\"text\":\"жа\"}\n{\"type\":\"done\"}";
        let split = records.find('ї').ok_or("missing fixture")? + 1;
        let (left, right) = records.as_bytes().split_at(split);
        socket.write_all(left).await?;
        tokio::task::yield_now().await;
        socket.write_all(right).await?;
        socket.shutdown().await?;
        let (mut socket, line, body) = accept(&listener).await?;
        assert!(line.starts_with("POST /local/conversations/abc-42/messages "));
        assert_eq!(
            serde_json::from_str::<Value>(&body)?["external_thread_id"],
            "abc-42"
        );
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: ping\n\ndata: {\"type\":\"delta\",\"text\":\"more\"}\n\ndata: [DONE]\n\n").await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    });
    let models = provider.list_models().await?;
    assert_eq!(models.len(), 2);
    assert_eq!(models[1].display_name, "Second");
    assert_eq!(models[1].auth_channel, AuthChannel::LocalDesktop);
    let (tx, mut rx) = mpsc::channel(8);
    let mut request = ChatRequest::new("питання");
    request.model = Some(ModelId("second".into()));
    request.events = Some(tx);
    let out = provider
        .stream_reply(request, CancellationToken::new())
        .await?;
    assert_eq!(out.full_text, "їжа");
    assert_eq!(
        rx.recv().await,
        Some(StreamChunk::ExternalThreadBound {
            external_thread_id: "abc-42".into()
        })
    );
    for text in ["ї", "жа"] {
        assert_eq!(
            rx.recv().await,
            Some(StreamChunk::Delta { text: text.into() })
        );
    }
    assert_eq!(
        rx.recv().await,
        Some(StreamChunk::Done {
            full_text: "їжа".into()
        })
    );
    assert_eq!(rx.recv().await, None);
    let mut continued = ChatRequest::new("again");
    continued.external_thread_id = out.external_thread_id;
    let next = provider
        .stream_reply(continued, CancellationToken::new())
        .await?;
    assert_eq!(next.full_text, "more");
    assert_eq!(next.external_thread_id.as_deref(), Some("abc-42"));
    server.await??;
    Ok(())
}

#[tokio::test]
async fn cancellation_interrupts_pending_read_after_a_live_delta() -> TestResult {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let provider =
        AntigravityProvider::from_endpoint(&format!("http://{}", listener.local_addr()?))?;
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        provider
            .stream_reply(ChatRequest::new("early"), cancel)
            .await,
        Err(AppError::Cancelled)
    ));
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::channel(1);
    let mut request = ChatRequest::new("now");
    request.events = Some(tx);
    let server = async {
        let (mut socket, _, body) = accept(&listener).await?;
        assert_eq!(serde_json::from_str::<Value>(&body)?["prompt"], "now");
        socket.write_all(STREAM).await?;
        socket
            .write_all(b"{\"type\":\"delta\",\"text\":\"live\"}\n")
            .await?;
        assert_eq!(
            rx.recv().await,
            Some(StreamChunk::Delta {
                text: "live".into()
            })
        );
        cancel.cancel();
        assert_eq!(rx.recv().await, None);
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (result, mock) = timeout(Duration::from_secs(5), async {
        tokio::join!(provider.stream_reply(request, cancel.child_token()), server)
    })
    .await?;
    mock?;
    assert!(matches!(result, Err(AppError::Cancelled)));
    Ok(())
}

#[tokio::test]
async fn claude_uses_only_the_explicit_transport_and_rejects_truncated_replies() -> TestResult {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let provider = ClaudeDesktopProvider::new(ClaudeTransport::LocalDesktop {
        endpoint: format!("http://{}", listener.local_addr()?),
    })?;
    assert_eq!(provider.auth_channel(), AuthChannel::LocalDesktop);
    let server = async {
        let (mut socket, _, _) = accept(&listener).await?;
        socket.write_all(STREAM).await?;
        socket
            .write_all(b"{\"type\":\"delta\",\"text\":\"partial\"}\n")
            .await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
    };
    let (reply, mock) = tokio::join!(
        provider.stream_reply(ChatRequest::new("test"), CancellationToken::new()),
        server
    );
    mock?;
    assert!(matches!(reply, Err(AppError::Provider(_))));
    let dir = tempfile::tempdir()?;
    let web = ClaudeDesktopProvider::new(ClaudeTransport::Chrome {
        app_data: dir.path().to_owned(),
        profile_name: "work".into(),
    })?;
    assert_eq!(web.auth_channel(), AuthChannel::WebSubscription);
    assert_eq!(web.provider_kind(), ProviderKind::ClaudeDesktop);
    assert!(matches!(web.list_models().await, Err(AppError::Auth(_))));
    Ok(())
}

#[test]
fn refuses_nonlocal_or_credential_bearing_urls() {
    for url in [
        "http://example.invalid",
        "http://test@localhost",
        "http://localhost/?query",
        "file:///tmp",
    ] {
        assert!(AntigravityProvider::from_endpoint(url).is_err());
    }
}
