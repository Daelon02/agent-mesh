use async_trait::async_trait;
use core_domain::*;
use futures_util::StreamExt;
use orchestrator::{MeshOrchestrator, ProviderFactory};
use providers::{
    AgentProvider, CancellationToken, ChatRequest, ProviderHealth, StreamChunk, StreamOutput,
};
use remote_control::{DeviceAction, RemoteControlHandle, TOKEN_KEY};
use reqwest::{
    multipart::{Form, Part},
    Client, StatusCode,
};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use storage::{InMemorySecretStore, SecretStore, SqliteRepository};
use tokio::time::timeout;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
struct Mock;
impl ProviderFactory for Mock {
    fn resolve(&self, _: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        Ok(Arc::new(Mock))
    }
}
#[async_trait]
impl AgentProvider for Mock {
    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::Gemini
    }
    fn auth_channel(&self) -> AuthChannel {
        AuthChannel::Subscription
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        Ok(vec![ModelDescriptor {
            provider_kind: self.provider_kind(),
            auth_channel: self.auth_channel(),
            model_id: ModelId("demo".into()),
            display_name: "Demo".into(),
            tier_hint: None,
        }])
    }
    async fn health(&self) -> ProviderHealth {
        ProviderHealth::Ready
    }
    async fn stream_reply(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        if req.prompt == "wait" {
            cancel.cancelled().await;
            return Err(AppError::Cancelled);
        }
        if let Some(tx) = req.events {
            tx.send(StreamChunk::Delta {
                text: "Вітаю".into(),
            })
            .await
            .map_err(|_| AppError::Cancelled)?;
        }
        Ok(StreamOutput {
            api_usage: None,
            full_text: if req.images.len() == 1
                && req.images[0].media_type == "image/png"
                && req.prompt.contains("тест документа")
            {
                "received both"
            } else {
                "Вітаю!"
            }
            .into(),
            external_thread_id: None,
        })
    }
}

fn http(port: u16) -> RemoteControlSettings {
    RemoteControlSettings {
        mode: RemoteAccessMode::LoopbackOnly { port },
        tls_enabled: false,
        ..Default::default()
    }
}
async fn ticket(handle: &RemoteControlHandle) -> TestResult<String> {
    let link = handle.issue_pairing_link(0).await?.0;
    Ok(link.split_once("#ticket=").ok_or("ticket")?.1.to_owned())
}
struct Fixture {
    credential: String,
    handle: RemoteControlHandle,
    engine: MeshOrchestrator,
    store: Arc<InMemorySecretStore>,
    api: String,
    ws: String,
    client: Client,
    agent: AgentId,
    chat: ChatId,
    manual: EdgeId,
}
impl Fixture {
    async fn start() -> TestResult<Self> {
        let repo = Arc::new(SqliteRepository::connect_and_migrate("sqlite::memory:").await?);
        let engine = MeshOrchestrator::new(repo, Arc::new(Mock));
        let ws = engine.create_workspace("test").await?;
        let [agent, b, c] = [1, 2, 3].map(|n| AgentId(Uuid::from_u128(n)));
        for id in [agent, b, c] {
            engine
                .create_agent(&AgentConfig {
                    verification_gate: None,
                    fan_in_policy: Default::default(),
                    id,
                    name: id.to_string(),
                    workspace_id: ws.id,
                    provider_kind: ProviderKind::Gemini,
                    auth_mode: AuthMode::Subscription {
                        session: SessionState::Ready,
                    },
                    node_target: NodeTarget::Local,
                    selected_model: None,
                    system_prompt: "PRIVATE_INSTRUCTION".into(),
                    canvas_x: 0.,
                    canvas_y: 0.,
                    created_at: 1,
                })
                .await?;
        }
        engine.refresh_models(agent).await?;
        let chat = engine.create_chat(agent, "demo").await?.id;
        let manual = engine
            .create_edge(agent, b, EdgeMode::Manual, None)
            .await?
            .id;
        engine
            .create_edge(agent, c, EdgeMode::RequireApproval, None)
            .await?;
        let store = Arc::new(InMemorySecretStore::default());
        let handle = RemoteControlHandle::start(http(0), engine.clone(), store.clone()).await?;
        let addr = handle.local_addr();
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let pair = client
            .post(format!("http://{addr}/api/v1/auth/pair"))
            .json(&json!({"ticket":ticket(&handle).await?}))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(pair.status(), 202);
        let credential = pair.headers()["set-cookie"]
            .to_str()?
            .split(';')
            .next()
            .and_then(|s| s.split_once('='))
            .ok_or("cookie")?
            .1
            .to_owned();
        let device = handle.devices().into_iter().next().ok_or("pending")?;
        handle.manage_device(device.id, DeviceAction::Trust).await?;
        Ok(Self {
            credential,
            handle,
            engine,
            store,
            api: format!("http://{addr}/api/v1"),
            ws: format!("ws://{addr}/ws/v1"),
            client,
            agent,
            chat,
            manual,
        })
    }
    fn token(&self) -> AppResult<String> {
        Ok(self.credential.clone())
    }
    async fn post(&self, path: &str, body: Value) -> TestResult<Value> {
        Ok(self
            .client
            .post(format!("{}{path}", self.api))
            .bearer_auth(self.token()?)
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
    async fn get(&self, path: &str) -> TestResult<Value> {
        Ok(self
            .client
            .get(format!("{}{path}", self.api))
            .bearer_auth(self.token()?)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }
}

#[tokio::test]
async fn authorization_rotation_and_port_release() -> TestResult {
    let f = Fixture::start().await?;
    let token = f.store.get_secret(TOKEN_KEY)?;
    assert_eq!(token.len(), 43);
    let snap = format!("{}/snapshot", f.api);
    let denied = f.client.get(&snap).send().await?;
    assert_eq!(denied.status(), 401);
    assert_eq!(denied.headers()["x-frame-options"], "DENY");
    assert_eq!(denied.headers()["x-content-type-options"], "nosniff");
    let csp = denied.headers()["content-security-policy"].to_str()?;
    assert!(csp.contains("default-src 'none'") && csp.contains("frame-ancestors 'none'"));
    let url = f.handle.urls().first().ok_or("missing URL")?;
    let link = f.handle.issue_pairing_link(0).await?.0;
    let once = link.split_once("#ticket=").ok_or("missing ticket")?.1;
    assert!(link.starts_with(url) && !link.contains(&token));
    for (path, mime, bytes) in [
        (
            "/favicon.svg",
            "image/svg+xml",
            include_bytes!("../../ui-iced/assets/app-icon.svg").as_slice(),
        ),
        (
            "/icon-180.png",
            "image/png",
            include_bytes!("../../ui-iced/assets/app-icon-180.png").as_slice(),
        ),
    ] {
        let icon = f.client.get(format!("{url}{path}")).send().await?;
        assert_eq!(icon.status(), 200);
        assert_eq!(icon.headers()["content-type"], mime);
        assert_eq!(icon.bytes().await?.as_ref(), bytes);
    }
    for path in ["/", "/app.js", "/app.css"] {
        let asset = f
            .client
            .get(format!("{url}{path}"))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(asset.headers()["cache-control"], "no-store");
        if path == "/" {
            assert!(asset.headers()["content-security-policy"]
                .to_str()?
                .contains("img-src 'self' blob:"));
        }
        let body = asset.text().await?;
        if path == "/" {
            assert!(body.contains(r#"rel="icon" type="image/svg+xml" href="/favicon.svg""#));
            assert!(body.contains(r#"href="/icon-180.png""#));
        }
        assert!(!body.is_empty() && !body.contains(&token));
    }
    assert_eq!(
        f.client
            .get(&snap)
            .bearer_auth("wrong")
            .send()
            .await?
            .status(),
        401
    );
    assert!(
        matches!(connect_async(f.ws.as_str()).await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==401)
    );
    let pair = f
        .client
        .post(format!("{}/auth/pair", f.api))
        .json(&json!({"ticket":once}))
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(
        f.client
            .post(format!("{}/auth/pair", f.api))
            .json(&json!({"ticket":once}))
            .send()
            .await?
            .status(),
        401
    );
    let cookie = pair.headers()["set-cookie"].to_str()?;
    assert!(
        cookie.contains("HttpOnly")
            && cookie.contains("SameSite=Strict")
            && !cookie.contains(&token)
    );
    let cookie = cookie.split(';').next().ok_or("cookie")?;
    let read = || f.client.get(&snap).header("Cookie", cookie);
    assert_eq!(read().send().await?.status(), 401);
    assert_eq!(
        f.client
            .get(&snap)
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        401
    );
    let request = f
        .handle
        .devices()
        .into_iter()
        .find(|s| s.code.is_some())
        .ok_or("missing request")?;
    let result: Value = f
        .client
        .get(format!("{}/auth/status", f.api))
        .header("Cookie", cookie)
        .send()
        .await?
        .json()
        .await?;
    assert!(result["code"].as_str() == request.code.as_deref());
    f.handle
        .manage_device(request.id, DeviceAction::Trust)
        .await?;
    let response = read().send().await?.error_for_status()?.text().await?;
    assert!(!response.contains("PRIVATE_INSTRUCTION") && !response.contains(&token));
    let mut req = f.ws.as_str().into_client_request()?;
    req.headers_mut().insert("Cookie", cookie.parse()?);
    req.headers_mut()
        .insert("Origin", "http://other.invalid".parse()?);
    assert!(
        matches!(connect_async(req.clone()).await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==403)
    );
    req.headers_mut().remove("Origin");
    let (mut ws, _) = connect_async(req).await?;
    timeout(Duration::from_secs(2), async {
        while f.handle.client_count() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    f.handle.rotate_token().await?;
    assert!(matches!(
        timeout(Duration::from_secs(2), ws.next()).await?,
        None | Some(Ok(Message::Close(_)))
    ));
    assert_eq!(read().send().await?.status(), 401);
    assert_eq!(
        f.client
            .get(&snap)
            .bearer_auth(&token)
            .send()
            .await?
            .status(),
        401
    );
    assert!(f.store.get_secret(TOKEN_KEY)? != token);
    let rotated_link = f.handle.issue_pairing_link(0).await?.0;
    assert!(f.get("/snapshot").await.is_err());
    let addr = f.handle.local_addr();
    f.handle.stop().await;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    drop(listener);
    let restarted = RemoteControlHandle::start(http(addr.port()), f.engine, f.store).await?;
    assert!(restarted.running());
    assert!(restarted.issue_pairing_link(0).await?.0 != rotated_link);
    restarted.stop().await;
    Ok(())
}

#[tokio::test]
async fn expired_and_hidden_links_are_unauthorized() -> TestResult {
    let f = Fixture::start().await?;
    let pair = |ticket: String| {
        f.client
            .post(format!("{}/auth/pair", f.api))
            .json(&json!({"ticket":ticket}))
            .send()
    };
    let expired = ticket(&f.handle).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(91)).await;
    tokio::time::resume();
    assert_eq!(pair(expired).await?.status(), 401);
    let hidden = ticket(&f.handle).await?;
    f.handle.cancel_pairing_tickets().await;
    assert_eq!(pair(hidden).await?.status(), 401);
    f.handle.stop().await;
    Ok(())
}

#[test]
fn old_remote_preferences_default_to_tls_and_thirty_days() -> TestResult {
    let settings: AppSettings =
        serde_json::from_value(json!({"remote_control":{"mode":{"Lan":{"port":8787}}}}))?;
    assert_eq!(
        settings.remote_control.mode,
        RemoteAccessMode::Lan { port: 8787 }
    );
    assert!(settings.remote_control.tls_enabled);
    assert_eq!(
        settings.remote_control.session_ttl,
        RemoteSessionTtl::Days30
    );
    Ok(())
}

#[tokio::test]
async fn pairing_rate_limit() -> TestResult {
    let f = Fixture::start().await?;
    for attempt in 1..=9 {
        let r = f
            .client
            .post(format!("{}/auth/pair", f.api))
            .json(&json!({"ticket":"wrong"}))
            .send()
            .await?;
        assert_eq!(
            r.status(),
            if attempt <= 8 {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::TOO_MANY_REQUESTS
            }
        );
    }
    f.handle.stop().await;
    Ok(())
}

#[tokio::test]
async fn live_turns_models_forwarding_and_decisions() -> TestResult {
    let f = Fixture::start().await?;
    let mut req = f.ws.as_str().into_client_request()?;
    req.headers_mut()
        .insert("Authorization", format!("Bearer {}", f.token()?).parse()?);
    let (mut ws, _) = connect_async(req).await?;
    let created = f
        .post("/chats", json!({"agent_id":f.agent,"title":"another"}))
        .await?;
    let created: ChatId = serde_json::from_value(created["id"].clone())?;
    f.client
        .patch(format!("{}/chats/{created}/model", f.api))
        .bearer_auth(f.token()?)
        .json(&json!({"model":"demo"}))
        .send()
        .await?
        .error_for_status()?;
    f.post(
        &format!("/chats/{created}/messages"),
        json!({"prompt":"wait"}),
    )
    .await?;
    f.post(&format!("/chats/{created}/cancel"), json!({}))
        .await?;
    timeout(Duration::from_secs(3), f.engine.wait_idle()).await?;
    let path = format!("/chats/{}/messages", f.chat);
    f.post(&path, json!({"prompt":"hi"})).await?;
    let mut delta = false;
    let mut committed = false;
    while !committed {
        let frame = timeout(Duration::from_secs(3), ws.next())
            .await?
            .ok_or("closed")??;
        if let Message::Text(t) = frame {
            let e: Value = serde_json::from_str(&t)?;
            if e["type"] == "MessageDelta" && e["text"] == "Вітаю" {
                delta = true
            }
            committed = e["type"] == "MessageCommitted" && e["message"]["content"] == "Вітаю!";
        }
    }
    assert!(delta);
    f.engine.wait_idle().await;
    let a = f.get("/snapshot").await?["pending_approvals"][0].clone();
    assert_eq!(a["preview"], "Вітаю!");
    f.post("/approvals/approve", a.clone()).await?;
    f.post(
        "/forward",
        json!({"source_message_id":a["source_message_id"],"edge_id":f.manual}),
    )
    .await?;
    f.engine.wait_idle().await;
    let snap = f.get("/snapshot").await?;
    let mut delivered = 0;
    for chat in snap["chats"].as_array().ok_or("chats")? {
        let messages = f
            .get(&format!(
                "/chats/{}/messages",
                chat["id"].as_str().ok_or("id")?
            ))
            .await?;
        if messages[0]["source_message_id"] == a["source_message_id"] {
            delivered += 1;
        }
    }
    assert_eq!(delivered, 2);
    f.post(&path, json!({"prompt":"again"})).await?;
    f.engine.wait_idle().await;
    let pending = f.get("/snapshot").await?["pending_approvals"][0].clone();
    f.post("/approvals/reject", pending).await?;
    assert_eq!(f.get("/snapshot").await?["pending_approvals"], json!([]));
    f.handle.stop().await;
    Ok(())
}

fn photo() -> TestResult<Vec<u8>> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    let pixels =
        image::RgbImage::from_fn(176, 124, |x, y| image::Rgb([x as u8, y as u8 + 100, 190]));
    pixels.write_to(&mut buffer, image::ImageFormat::Bmp)?;
    Ok(buffer.into_inner())
}

fn document() -> TestResult<Vec<u8>> {
    use std::io::{Cursor, Write};
    let mut doc = zip::ZipWriter::new(Cursor::new(Vec::new()));
    doc.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )?;
    doc.write_all("<w:document><w:p><w:t>тест документа</w:t></w:p></w:document>".as_bytes())?;
    Ok(doc.finish()?.into_inner())
}

impl Fixture {
    async fn upload(&self, form: Form) -> TestResult<reqwest::Response> {
        Ok(self
            .client
            .post(format!("{}/chats/{}/attachments", self.api, self.chat))
            .bearer_auth(self.token()?)
            .multipart(form)
            .send()
            .await?)
    }
}

#[tokio::test]
async fn browser_files_reach_provider_and_open_on_both_clients() -> TestResult {
    let f = Fixture::start().await?;
    let desktop = attachment_codec::attachment("pending.txt".into(), b"still editing".to_vec())?;
    f.engine
        .save_draft(f.chat, "draft", Some(&[desktop]))
        .await?;
    let bytes = photo()?;
    let doc = document()?;
    // A file-only submission needs no synthetic prompt in the history.
    let form = Form::new()
        .part("file", Part::bytes(bytes.clone()).file_name("фото.bmp"))
        .part("file", Part::bytes(doc.clone()).file_name("report.docx"));
    f.upload(form).await?.error_for_status()?;
    timeout(Duration::from_secs(4), f.engine.wait_idle()).await?;
    let history = f.get(&format!("/chats/{}/messages", f.chat)).await?;
    let m = &history[0];
    assert_eq!(m["content"], "");
    assert_eq!(history[1]["content"], "received both");
    assert_eq!(m["attachments"][0]["image"], true);
    assert_eq!(m["attachments"][0]["name"], "фото.bmp");
    assert_eq!(m["attachments"][1]["ordinal"], 1);
    assert_eq!(m["attachments"][1]["image"], false);
    let id: MessageId = serde_json::from_value(m["id"].clone())?;
    assert_eq!(f.engine.attachment_previews(f.chat).await?.len(), 2);
    assert_eq!(
        f.engine.attachment_bytes(id, 0).await?.as_deref(),
        Some(bytes.as_slice())
    );
    assert_eq!(
        f.engine.attachment_text(id, 1).await?.as_deref(),
        Some("тест документа\n")
    );
    let draft = f.engine.load_draft(f.chat).await?;
    assert_eq!(draft.text, "draft");
    assert_eq!(draft.files[0].body.text(), Some("still editing"));
    let url = format!("{}/messages/{id}/attachments", f.api);
    let token = f.token()?;
    let read = |part: &str| f.client.get(format!("{url}/{part}")).bearer_auth(&token);
    for (kind, width) in [("thumbnail", PREVIEW_SIDE), ("preview", 176)] {
        let r = read(&format!("0/{kind}"))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(r.headers()["content-type"], "image/png");
        assert_eq!(image::load_from_memory(&r.bytes().await?)?.width(), width);
    }
    for (idx, original) in [bytes, doc].iter().enumerate() {
        let r = read(&format!("{idx}/download"))
            .send()
            .await?
            .error_for_status()?;
        assert_eq!(r.headers()["content-type"], "application/octet-stream");
        assert!(r.headers()["content-disposition"]
            .to_str()?
            .starts_with("attachment;"));
        assert!(r.bytes().await?.as_ref() == original);
    }
    let r = read("1/preview").send().await?.error_for_status()?;
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(r.text().await?, "тест документа\n");
    assert_eq!(read("7/download").send().await?.status(), 404);
    assert_eq!(
        f.client
            .get(format!("{url}/0/preview"))
            .send()
            .await?
            .status(),
        401
    );
    let local = attachment_codec::attachment("source.html".into(), b"<b>hello</b>".to_vec())?;
    f.engine
        .send_with_attachments(f.chat, "from desktop", vec![local])
        .await?;
    f.engine.wait_idle().await;
    let history = f.get(&format!("/chats/{}/messages", f.chat)).await?;
    let second = history[2]["id"].as_str().ok_or("missing desktop message")?;
    let r = f
        .client
        .get(format!("{}/messages/{second}/attachments/0/preview", f.api))
        .bearer_auth(f.token()?)
        .send()
        .await?
        .error_for_status()?;
    assert_eq!(r.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(r.text().await?, "<b>hello</b>");
    f.handle.stop().await;
    Ok(())
}

#[tokio::test]
async fn reject_unauthorized_or_invalid_uploads_without_partial_messages() -> TestResult {
    let f = Fixture::start().await?;
    let url = format!("{}/chats/{}/attachments", f.api, f.chat);
    assert_eq!(f.client.post(url).send().await?.status(), 401);
    let form = || {
        Form::new()
            .text("prompt", "note")
            .part("file", Part::text("first").file_name("ok.txt"))
    };
    for name in ["../test.txt", "broken.png", "fake.pdf"] {
        let invalid = form().part("file", Part::text("invalid").file_name(name));
        assert_eq!(f.upload(invalid).await?.status(), 422);
    }
    let too_many = (0..MAX_ATTACHMENTS).fold(form(), |f, _| {
        f.part("file", Part::text("more").file_name("note.txt"))
    });
    assert_eq!(f.upload(too_many).await?.status(), 413);
    for size in [MAX_TEXT_BYTES, MAX_ATTACHMENT_BYTES] {
        let large = form().part("file", Part::bytes(vec![b'x'; size]).file_name("large.txt"));
        assert_eq!(f.upload(large).await?.status(), 413);
    }
    assert!(f.engine.list_messages(f.chat).await?.is_empty());
    assert!(f.engine.attachment_previews(f.chat).await?.is_empty());
    f.upload(form()).await?.error_for_status()?;
    f.engine.wait_idle().await;
    assert_eq!(f.engine.list_messages(f.chat).await?[0].content, "note");
    f.handle.stop().await;
    Ok(())
}
#[tokio::test]
async fn only_desktop_approved_devices_survive_restart_and_revocation_is_selective() -> TestResult {
    let f = Fixture::start().await?;
    let gate = format!("{}/auth/pair", f.api);
    let request = |ticket: String| f.client.post(&gate).json(&json!({"ticket":ticket})).send();
    let cookie = |response: &reqwest::Response| -> TestResult<String> {
        Ok(response.headers()["set-cookie"]
            .to_str()?
            .split(';')
            .next()
            .ok_or("cookie")?
            .to_owned())
    };
    let denied = cookie(&request(ticket(&f.handle).await?).await?)?;
    let find_pending = || {
        f.handle
            .devices()
            .into_iter()
            .find(|d| d.code.is_some())
            .ok_or("no pending device")
    };
    f.handle
        .manage_device(find_pending()?.id, DeviceAction::Reject)
        .await?;
    let status = format!("{}/auth/status", f.api);
    assert_eq!(
        f.client
            .get(&status)
            .header("Cookie", denied)
            .send()
            .await?
            .status(),
        401
    );
    let second = cookie(&request(ticket(&f.handle).await?).await?)?;
    let id = find_pending()?.id;
    let mut req = f.ws.as_str().into_client_request()?;
    req.headers_mut().insert("Cookie", second.parse()?);
    assert!(
        matches!(connect_async(req.clone()).await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==401)
    );
    let get = || {
        f.client
            .get(format!("{}/snapshot", f.api))
            .header("Cookie", &second)
            .send()
    };
    assert_eq!(get().await?.status(), 401);
    f.handle.manage_device(id, DeviceAction::Trust).await?;
    assert_eq!(get().await?.status(), 200);
    let addr = f.handle.local_addr();
    f.handle.stop().await;
    let server =
        RemoteControlHandle::start(http(addr.port()), f.engine.clone(), f.store.clone()).await?;
    assert_eq!(server.devices().len(), 2);
    assert_eq!(get().await?.status(), 200);
    let (mut ws, _) = connect_async(req).await?;
    server.manage_device(id, DeviceAction::Revoke).await?;
    assert!(matches!(
        timeout(Duration::from_secs(2), ws.next()).await?,
        None | Some(Ok(Message::Close(_)))
    ));
    assert_eq!(get().await?.status(), 401);
    f.get("/snapshot").await?;
    server.stop().await;
    let restarted =
        RemoteControlHandle::start(http(addr.port()), f.engine.clone(), f.store.clone()).await?;
    assert_eq!(get().await?.status(), 401);
    assert_eq!(restarted.devices().len(), 1);
    restarted.stop().await;
    Ok(())
}

#[tokio::test]
async fn shared_drafts_sync_both_ways_and_reject_stale_writes_and_sends() -> TestResult {
    let f = Fixture::start().await?;
    let token = f.token()?;
    let route = format!("/chats/{}/draft", f.chat);
    let url = format!("{}{}", f.api, route);
    let mut ws_req = f.ws.as_str().into_client_request()?;
    ws_req
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse()?);
    let (mut ws, _) = connect_async(ws_req).await?;
    assert_eq!(f.client.get(&url).send().await?.status(), 401);
    let snapshot = f.get(&route).await?;
    assert_eq!(snapshot["revision"], 0);
    let instance = snapshot["instance"].as_str().ok_or("missing instance")?;
    assert_eq!(
        f.client
            .patch(format!("{url}/0"))
            .bearer_auth(&token)
            .header("X-Mesh-Instance", "previous")
            .json(&json!({"text":"stale"}))
            .send()
            .await?
            .status(),
        412
    );
    let bytes = photo()?;
    let form = Form::new()
        .text("prompt", "З телефона")
        .part("file", Part::bytes(bytes.clone()).file_name("phone.bmp"));
    f.client
        .put(format!("{url}/0"))
        .bearer_auth(&token)
        .header("X-Mesh-Instance", instance)
        .multipart(form)
        .send()
        .await?
        .error_for_status()?;
    let event = timeout(Duration::from_secs(3), ws.next())
        .await?
        .ok_or("no event")??;
    let wire: Value = serde_json::from_str(event.to_text()?)?;
    assert_eq!(wire["type"], "DraftChanged");
    assert_eq!(wire["revision"], 1);
    assert!(!event.to_text()?.contains("З телефона"));
    let d = f.engine.load_draft(f.chat).await?;
    assert_eq!(d.text, "З телефона");
    assert_eq!(d.files[0].body.original(), Some(bytes.as_slice()));
    f.engine.save_draft(f.chat, "Дописано на ПК", None).await?;
    assert_eq!(f.get(&route).await?["text"], "Дописано на ПК");
    let patch = |rev| {
        f.client
            .patch(format!("{url}/{rev}"))
            .bearer_auth(&token)
            .header("X-Mesh-Instance", instance)
            .json(&json!({"text":"Продовження"}))
            .send()
    };
    assert_eq!(patch(1).await?.status(), 412);
    assert_eq!(patch(2).await?.status(), 200);
    let get_file = || {
        f.client
            .get(format!("{url}/1/files/0/original"))
            .bearer_auth(&token)
            .header("X-Mesh-Instance", instance)
            .send()
    };
    assert_eq!(get_file().await?.bytes().await?.as_ref(), bytes.as_slice());
    assert!(f.engine.list_messages(f.chat).await?.is_empty());
    let send = || {
        f.client
            .post(format!("{url}/3/send"))
            .bearer_auth(&token)
            .header("X-Mesh-Instance", instance)
            .send()
    };
    assert_eq!(send().await?.status(), 200);
    f.engine.wait_idle().await;
    assert_eq!(send().await?.status(), 412);
    assert_eq!(get_file().await?.status(), 412);
    assert_eq!(patch(3).await?.status(), 412);
    let messages = f.engine.list_messages(f.chat).await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].content, "Продовження");
    assert_eq!(
        f.engine.attachment_bytes(messages[0].id, 0).await?,
        Some(bytes)
    );
    assert_eq!(f.get(&route).await?["attachments"], json!([]));
    assert!(f.engine.load_draft(f.chat).await?.text.is_empty());
    let file = attachment_codec::attachment("desktop.docx".into(), document()?)?;
    f.engine.save_draft(f.chat, "", Some(&[file])).await?;
    assert_eq!(
        f.get(&route).await?["attachments"][0]["name"],
        "desktop.docx"
    );
    let cleared = Form::new().text("prompt", "");
    f.client
        .put(format!("{url}/5"))
        .bearer_auth(&token)
        .header("X-Mesh-Instance", instance)
        .multipart(cleared)
        .send()
        .await?
        .error_for_status()?;
    assert!(f.engine.load_draft(f.chat).await?.files.is_empty());
    f.handle.stop().await;
    Ok(())
}

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use p256::{
    ecdsa::{signature::Signer, Signature, SigningKey},
    pkcs8::EncodePublicKey,
};
use remote_control::DeviceScope;
use sha2::{Digest, Sha256};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_tungstenite::{connect_async_tls_with_config, Connector};

#[tokio::test]
async fn tls_cookie_signed_api_and_one_use_socket() -> TestResult {
    let f = Fixture::start().await?;
    f.handle.stop().await;
    let settings = RemoteControlSettings {
        mode: RemoteAccessMode::LoopbackOnly { port: 0 },
        session_ttl: RemoteSessionTtl::Days7,
        ..Default::default()
    };
    let server = RemoteControlHandle::start(settings, f.engine.clone(), f.store.clone()).await?;
    let addr = server.local_addr();
    let der = server.certificate_der().ok_or("missing certificate")?;
    let fingerprint = Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    assert_eq!(server.cert_fingerprint(), Some(fingerprint.as_str()));
    let origin = format!("https://{addr}");
    assert_eq!(server.urls(), std::slice::from_ref(&origin));
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .add_root_certificate(reqwest::Certificate::from_der(der)?)
        .build()?;
    let key = SigningKey::from_slice(&[7; 32])?;
    let pk = key.verifying_key().to_public_key_der()?;
    let pair=client.post(format!("{origin}/api/v1/auth/pair")).header("Origin",&origin)
        .json(&json!({"ticket":ticket(&server).await?,"pubkey":URL_SAFE_NO_PAD.encode(pk.as_bytes())})).send().await?.error_for_status()?;
    assert_eq!(pair.status(), 202);
    let h = pair.headers();
    assert!(h["content-security-policy"]
        .to_str()?
        .contains(&format!("wss://{addr}")));
    let cookie = h["set-cookie"].to_str()?;
    assert!(cookie.contains("; Secure") && cookie.contains("Max-Age=604800"));
    let cookie = cookie.split(';').next().ok_or("cookie")?;
    let device = server
        .devices()
        .into_iter()
        .find(|d| d.code.is_some())
        .ok_or("no request")?;
    assert!(device.key_bound);
    server
        .manage_device(
            device.id,
            DeviceAction::SetScope(DeviceScope::Projects(vec![
                f.engine.get_agent(f.agent).await?.workspace_id,
            ])),
        )
        .await?;
    server.manage_device(device.id, DeviceAction::Trust).await?;
    let request = |path: &str, method: reqwest::Method| {
        client
            .request(method, format!("{origin}{path}"))
            .header("Cookie", cookie)
    };
    let snap = "/api/v1/snapshot";
    assert_eq!(
        request(snap, reqwest::Method::GET).send().await?.status(),
        401
    );
    let proof =
        async |path: &str, method: reqwest::Method| -> TestResult<reqwest::RequestBuilder> {
            let response: Value = request("/api/v1/auth/challenge", reqwest::Method::POST)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let nonce = response["nonce"].as_str().ok_or("nonce")?;
            let sig: Signature =
                key.try_sign(format!("mesh-v1\n{nonce}\n{method}\n{path}").as_bytes())?;
            Ok(request(path, method)
                .header("X-Mesh-Nonce", nonce)
                .header("X-Mesh-Signature", URL_SAFE_NO_PAD.encode(sig.to_bytes())))
        };
    let signed = proof(snap, reqwest::Method::GET).await?;
    let again = signed.try_clone().ok_or("clone")?;
    assert_eq!(signed.send().await?.status(), 200);
    assert_eq!(again.send().await?.status(), 401);
    let mut forged = proof(snap, reqwest::Method::GET).await?.build()?;
    forged
        .headers_mut()
        .insert("X-Mesh-Signature", URL_SAFE_NO_PAD.encode([0; 64]).parse()?);
    assert_eq!(client.execute(forged).await?.status(), 401);
    let mut roots = RootCertStore::empty();
    roots.add(der.to_vec().into())?;
    let cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connector = Connector::Rustls(Arc::new(cfg));
    let mut ws = format!("wss://{addr}/ws/v1").into_client_request()?;
    ws.headers_mut().insert("Cookie", cookie.parse()?);
    let open = |r| connect_async_tls_with_config(r, None, false, Some(connector.clone()));
    assert!(
        matches!(open(ws.clone()).await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==401)
    );
    let permit: Value = proof("/api/v1/auth/ws-ticket", reqwest::Method::POST)
        .await?
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ws.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("mesh.{}", permit["ws_ticket"].as_str().ok_or("permit")?).parse()?,
    );
    let (mut socket, _) = open(ws.clone()).await?;
    assert!(
        matches!(open(ws).await,Err(tokio_tungstenite::tungstenite::Error::Http(r)) if r.status()==401)
    );
    socket.close(None).await?;
    server.stop().await;
    let restart = RemoteControlHandle::start(settings, f.engine, f.store).await?;
    assert_eq!(restart.cert_fingerprint(), Some(fingerprint.as_str()));
    assert!(restart
        .devices()
        .iter()
        .any(|d| d.id == device.id && d.key_bound && matches!(d.scope, DeviceScope::Projects(_))));
    restart.stop().await;
    Ok(())
}

#[tokio::test]
async fn scope_filters_snapshots_resources_and_live_events() -> TestResult {
    let f = Fixture::start().await?;
    let device = f.handle.devices().into_iter().next().ok_or("device")?;
    let scope = |value| {
        f.handle
            .manage_device(device.id, DeviceAction::SetScope(value))
    };
    let mut hidden = f.engine.get_agent(f.agent).await?;
    let allowed = hidden.workspace_id;
    hidden.workspace_id = f.engine.create_workspace("hidden").await?.id;
    hidden.id = AgentId(Uuid::from_u128(42));
    f.engine.create_agent(&hidden).await?;
    let other = f.engine.create_chat(hidden.id, "hidden").await?.id;
    f.engine
        .send_remote_message(other, "private".into(), Vec::new())
        .await?;
    f.engine.wait_idle().await;
    let private_message = f
        .engine
        .list_messages(other)
        .await?
        .first()
        .ok_or("private message")?
        .id;
    let edge = f
        .engine
        .create_edge(f.agent, hidden.id, EdgeMode::Manual, None)
        .await?;
    f.post(
        &format!("/chats/{}/messages", f.chat),
        json!({"prompt":"hi"}),
    )
    .await?;
    f.engine.wait_idle().await;
    let get = |path: String| {
        f.client
            .get(format!("{}{path}", f.api))
            .bearer_auth(&f.credential)
            .send()
    };
    scope(DeviceScope::ApprovalsOnly).await?;
    let snapshot = f.get("/snapshot").await?;
    let approval = snapshot["pending_approvals"][0].clone();
    assert!(approval["preview"].is_null() && approval["edge_id"].is_string());
    assert_eq!(snapshot["chats"], json!([]));
    for route in [
        format!("/chats/{}/messages", f.chat),
        format!("/chats/{}/draft", f.chat),
        format!(
            "/messages/{}/attachments/0/preview",
            approval["source_message_id"].as_str().ok_or("source")?
        ),
    ] {
        assert_eq!(get(route).await?.status(), 403);
    }
    assert_eq!(
        f.client
            .post(format!("{}/chats/{}/messages", f.api, f.chat))
            .bearer_auth(&f.credential)
            .json(&json!({"prompt":"no"}))
            .send()
            .await?
            .status(),
        403
    );
    f.post("/approvals/reject", approval.clone()).await?;
    scope(DeviceScope::Projects(vec![allowed])).await?;
    let snap = f.get("/snapshot").await?;
    assert!(!snap.to_string().contains("hidden"));
    assert_eq!(snap["workspaces"].as_array().ok_or("workspaces")?.len(), 1);
    assert_eq!(get(format!("/chats/{other}/messages")).await?.status(), 403);
    assert_eq!(get(format!("/chats/{other}/draft")).await?.status(), 403);
    assert_eq!(
        get(format!("/chats/{other}/draft/0/files/0/original"))
            .await?
            .status(),
        403
    );
    assert_eq!(
        get(format!(
            "/messages/{private_message}/attachments/0/download"
        ))
        .await?
        .status(),
        403
    );
    assert_eq!(
        f.client
            .post(format!("{}/chats", f.api))
            .bearer_auth(&f.credential)
            .json(&json!({"agent_id":hidden.id}))
            .send()
            .await?
            .status(),
        403
    );
    assert_eq!(
        get(format!("/chats/{}/messages", f.chat)).await?.status(),
        200
    );
    assert_eq!(
        f.client
            .post(format!("{}/forward", f.api))
            .bearer_auth(&f.credential)
            .json(&json!({"source_message_id":approval["source_message_id"],"edge_id":edge.id}))
            .send()
            .await?
            .status(),
        403
    );
    let mut req = f.ws.as_str().into_client_request()?;
    req.headers_mut()
        .insert("Authorization", format!("Bearer {}", f.credential).parse()?);
    let (mut ws, _) = connect_async(req).await?;
    f.engine.save_draft(other, "hidden", None).await?;
    f.engine.save_draft(f.chat, "visible", None).await?;
    let event = timeout(Duration::from_secs(2), ws.next())
        .await?
        .ok_or("closed")??;
    let data: Value = serde_json::from_str(event.to_text()?)?;
    assert_eq!(data["chat_id"], json!(f.chat));
    scope(DeviceScope::ApprovalsOnly).await?;
    assert!(matches!(
        timeout(Duration::from_secs(2), ws.next()).await?,
        None | Some(Ok(Message::Close(_)))
    ));
    f.handle.stop().await;
    Ok(())
}
