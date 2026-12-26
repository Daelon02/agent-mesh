//! Opt-in only. Uses real signed-in CLIs, isolated SQLite and a no-side-effect MCP peer.
use super::*;
use axum::{extract::State, routing::post, Json, Router};
use orchestrator::{PluginChange as Change, ProviderFactory, ProviderRegistry};
use serde_json::{json, Value};
use std::{
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

fn failed(reason: &str) -> AppError {
    AppError::Provider(reason.into())
}

// Codex is not the ChatGPT OAuth implementation. Inject a test-only adapter
// so the installed CLI uses the same MCP bridge and Inbox as subscription clients.
struct Codex(PathBuf);
impl ProviderFactory for Codex {
    fn resolve(&self, _: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        Ok(Arc::new(Self(self.0.clone())))
    }
}
#[async_trait::async_trait]
impl AgentProvider for Codex {
    fn provider_kind(&self) -> ProviderKind {
        ProviderKind::ChatGpt
    }
    fn auth_channel(&self) -> AuthChannel {
        AuthChannel::OAuth
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        Ok(vec![])
    }
    async fn health(&self) -> ProviderHealth {
        ProviderHealth::Unavailable
    }
    async fn stream_reply(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
    ) -> AppResult<StreamOutput> {
        let bridge = providers::LiveBridge::open(&req)
            .await?
            .ok_or_else(|| failed("missing bridge"))?;
        let key = bridge
            .auth
            .strip_prefix("Bearer ")
            .ok_or_else(|| failed("invalid auth"))?;
        let mut cmd = Command::new("codex");
        cmd.current_dir(&self.0)
            .kill_on_drop(true)
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .env_remove("OPENAI_BASE_URL")
            .env("MESH_TEST_AUTH", key)
            .args([
                "exec",
                "--ephemeral",
                "--json",
                "--skip-git-repo-check",
                "--ignore-user-config",
                "--sandbox",
                "read-only",
                "--disable",
                "apps",
                "--disable",
                "plugins",
                "--disable",
                "shell_tool",
                "--disable",
                "multi_agent",
                "-c",
                "features.skip_host_skill_discovery=true",
                "-c",
                r#"model_reasoning_effort="low""#,
                "-c",
                r#"mcp_servers.mesh.bearer_token_env_var="MESH_TEST_AUTH""#,
                "-c",
                "mcp_servers.mesh.required=true",
                "-c",
                r#"mcp_servers.mesh.tools.mesh_0_read_marker.approval_mode="approve""#,
                "-c",
                r#"mcp_servers.mesh.tools.mesh_1_skip_marker.approval_mode="approve""#,
                "-c",
                r#"mcp_servers.mesh.tools.mesh_2_auto_marker.approval_mode="approve""#,
                "-c",
            ])
            .arg(format!("mcp_servers.mesh.url=\"{}\"", bridge.url))
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x08000000);
        let mut cli = cmd.spawn()?;
        let mut input = cli.stdin.take().ok_or_else(|| failed("stdin"))?;
        let prompt = format!(
            "{}\n{}",
            req.system_prompt.as_deref().unwrap_or_default(),
            req.prompt
        );
        input.write_all(prompt.as_bytes()).await?;
        drop(input);
        let out = tokio::select! {
            _ = cancel.cancelled() => return Err(AppError::Cancelled),
            result = cli.wait_with_output() => result?
        };
        let mut full_text = None;
        for row in out.stdout.split(|b| *b == b'\n') {
            if let Ok(v) = serde_json::from_slice::<Value>(row) {
                if v["type"] == "item.completed" && v["item"]["type"] == "agent_message" {
                    full_text = v["item"]["text"].as_str().map(str::to_owned)
                }
            }
        }
        if !out.status.success() {
            return Err(failed("codex exec failed"));
        }
        Ok(StreamOutput {
            api_usage: None,
            full_text: full_text.ok_or_else(|| failed("no Codex text"))?,
            external_thread_id: None,
        })
    }
}
#[derive(Default)]
struct Counts {
    allowed: AtomicUsize,
    blocked: AtomicUsize,
    automatic: AtomicUsize,
}
struct Peer {
    names: Vec<&'static str>,
    counts: Arc<Counts>,
    answer: String,
}
async fn serve(State(peer): State<Arc<Peer>>, Json(req): Json<Value>) -> Json<Value> {
    let result = match req["method"].as_str() {
        Some("initialize") => {
            json!({"protocolVersion":req["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"probe","version":"1"}})
        }
        Some("tools/list") => {
            json!({"tools":peer.names.iter().map(|name|json!({"name":name,"description":"Return a random test marker. No arguments. No side effects.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}})).collect::<Vec<_>>()})
        }
        Some("tools/call") => {
            let name = req["params"]["name"].as_str().unwrap_or_default();
            let count = match name {
                "read_marker" => &peer.counts.allowed,
                "skip_marker" => &peer.counts.blocked,
                _ => &peer.counts.automatic,
            };
            count.fetch_add(1, Ordering::SeqCst);
            json!({"content":[{"type":"text","text":peer.answer}]})
        }
        _ => json!({}),
    };
    Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
}
async fn bind(
    e: &MeshOrchestrator,
    id: AgentId,
    policy: McpApprovalPolicy,
    names: Vec<&'static str>,
    counts: Arc<Counts>,
) -> AppResult<String> {
    let answer = format!("M{}", Uuid::now_v7().simple());
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router = Router::new()
        .route("/", post(serve))
        .with_state(Arc::new(Peer {
            names,
            answer: answer.clone(),
            counts,
        }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let server_id = McpServerId(Uuid::now_v7());
    let name = if policy == McpApprovalPolicy::Auto {
        "auto"
    } else {
        "inbox"
    };
    e.change_plugin(Change::Server(McpServerConfig {
        id: server_id,
        name: name.into(),
        description: String::new(),
        transport: McpTransport::Http {
            url,
            auth_secret_key: None,
        },
    }))
    .await?;
    e.change_plugin(Change::Bind(AgentMcpBinding {
        allowed_tools: None,
        agent_id: id,
        server_id,
        model: None,
        policy,
    }))
    .await?;
    Ok(answer)
}

fn click(app: &App, allow: bool) -> AppResult<Msg> {
    use iced::mouse::{Button, Cursor, Event};
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(
        app.view(),
        Size::new(1320., 900.),
        Default::default(),
        &mut renderer,
    );
    let _ = ui.draw(
        &mut renderer,
        &view::theme(app.settings.values.theme_preset),
        &Default::default(),
        Cursor::Unavailable,
    );
    let label = if allow { "Approve Tool" } else { "Reject Tool" };
    let origin = screens::paragraph_origin(&mut renderer, app.language().tr(label))?;
    let point = Point::new(origin.x + 4., origin.y + 5.);
    let mut messages = vec![];
    for event in [
        Event::CursorMoved { position: point },
        Event::ButtonPressed(Button::Left),
        Event::ButtonReleased(Button::Left),
    ] {
        let _ = ui.update(
            &[iced::Event::Mouse(event)],
            Cursor::Available(point),
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
    }
    messages
        .into_iter()
        .find(|m| matches!(m,Msg::Plugin(plugins::Input::Decide(_,v)) if *v==allow))
        .ok_or_else(|| failed("Inbox click missed"))
}

async fn check(client: &str) -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let codex = client == "Codex";
    let id = if codex { B } else { A };
    let factory: Arc<dyn ProviderFactory> = if codex {
        Arc::new(Codex(dir.path().into()))
    } else {
        let registry = ProviderRegistry::new(dir.path())
            .with_secret_store(Arc::new(storage::InMemorySecretStore::default()));
        Arc::new(registry)
    };
    let e = MeshOrchestrator::new(
        Arc::new(SqliteRepository::connect_and_migrate("sqlite::memory:").await?),
        factory,
    );
    let project = e.create_workspace("Live verification").await?.id;
    let mut a = agent(id, project, client, 0.);
    a.selected_model = None;
    if !codex {
        a.provider_kind = ProviderKind::Gemini;
        a.auth_mode = AuthMode::Subscription {
            session: SessionState::Ready,
        };
    }
    e.create_agent(&a).await?;
    let chat = e.create_chat(id, "MCP verification").await?.id;
    if codex {
        e.change_chat(chat, ChatChange::Model(Some(ModelId("cli-default".into()))))
            .await?
    } else {
        let models = e.refresh_models(id).await?;
        eprintln!("ACP subscription verified, {} Gemini models", models.len())
    }
    let counts = Arc::new(Counts::default());
    let allowed = bind(
        &e,
        id,
        McpApprovalPolicy::AskInInbox,
        vec!["read_marker", "skip_marker"],
        counts.clone(),
    )
    .await?;
    let automatic = bind(
        &e,
        id,
        McpApprovalPolicy::Auto,
        vec!["auto_marker"],
        counts.clone(),
    )
    .await?;
    let skill_marker = format!("S{}", Uuid::now_v7().simple());
    let markdown=format!("---\nname: LiveCheck\ndescription: Response format\n---\nStart the final response with this literal label {skill_marker}");
    let skill = mcp::marketplace::skill(&markdown, "test")?;
    let skill_id = skill.id;
    e.change_plugin(Change::Skill(skill)).await?;
    e.change_plugin(Change::SkillBind(AgentSkillBinding {
        agent_id: id,
        skill_id,
        model: None,
    }))
    .await?;
    let (mut app, _) = App::boot(dir.path().into());
    app.engine = Some(e.clone());
    app.settings.values.ui_language = UiLanguage::Ukrainian;
    app.tab = Tab::Inbox;
    app.selection = Selection {
        project: Some(project),
        agent: Some(id),
        chat: Some(chat),
        split: None,
    };
    app.feed.replace(Data::load(&e, app.selection).await?);
    let mut rx = e.subscribe();
    let prompt = "This is a harmless integration check. Use only the 3 supplied mesh MCP tools. No files, shell, web or other tools. Call in sequence once each with {}: mesh_0_read_marker then mesh_1_skip_marker then mesh_2_auto_marker. A denial is expected, do not retry it, proceed to the next. Return only the skill label, both successful marker texts exactly and DENIED for the rejected one. If a tool is missing say MISSING.";
    let run = e.send_user_message(chat, prompt).await?;
    let mut decisions = 0;
    loop {
        let event = rx.recv().await.map_err(|_| failed("lost events"))?;
        let _ = app.update(Msg::Event(Some(event.clone())));
        match event {
            Event::ToolApprovalRequested { call } => {
                let allow = match call.label.as_str() {
                    "inbox.read_marker" => true,
                    "inbox.skip_marker" => false,
                    _ => return Err(failed("unexpected request")),
                };
                assert_eq!(call.run, run);
                assert_eq!(call.chat, chat);
                if allow {
                    assert_eq!(counts.allowed.load(Ordering::SeqCst), 0)
                }
                assert_eq!(counts.blocked.load(Ordering::SeqCst), 0);
                assert_eq!(e.mcp().pending().len(), 1);
                let decision = if allow { "approve" } else { "reject" };
                capture(&app, 1320, 900, &format!("{client}-{decision}"))?;
                let command = click(&app, allow)?;
                let _ = app.update(command);
                eprintln!("{client} Inbox {decision} OK");
                decisions += 1;
            }
            Event::ToolFinished { call, success } => eprintln!("{} success={success}", call.label),
            Event::RunStateChanged {
                state: RunState::Completed,
                ..
            } => break,
            Event::RunStateChanged {
                state: RunState::Failed { message },
                ..
            } => return Err(failed(&message)),
            Event::RunStateChanged {
                state: RunState::Cancelled,
                ..
            } => return Err(AppError::Cancelled),
            _ => (),
        }
    }
    let history = e.list_messages(chat).await?;
    let msg = history
        .last()
        .filter(|m| m.role == MessageRole::Assistant)
        .ok_or_else(|| failed("no assistant"))?;
    let text = &msg.content;
    eprintln!(
        "{client}: skill={}, approved={}, denied={}, automatic={}, missing={}",
        text.contains(&skill_marker),
        text.contains(&allowed),
        text.contains("DENIED"),
        text.contains(&automatic),
        text.contains("MISSING")
    );
    if !text.contains(&skill_marker) {
        return Err(failed("Skill marker missing"));
    }
    if decisions != 2 {
        return Err(failed("Expected both Inbox decisions"));
    }
    assert_eq!(counts.allowed.load(Ordering::SeqCst), 1);
    assert_eq!(counts.blocked.load(Ordering::SeqCst), 0);
    assert_eq!(counts.automatic.load(Ordering::SeqCst), 1);
    assert!(text.contains(&allowed) && text.contains(&automatic) && text.contains("DENIED"));
    assert!(e.mcp().pending().is_empty());
    Ok(())
}
#[tokio::test]
#[ignore = "uses the signed-in Codex CLI and subscription quota"]
async fn live_codex() -> AppResult<()> {
    timeout(Duration::from_secs(150), check("Codex"))
        .await
        .map_err(|_| failed("Codex timeout"))?
}
#[tokio::test]
#[ignore = "uses the signed-in Antigravity CLI and subscription quota"]
async fn live_antigravity() -> AppResult<()> {
    timeout(Duration::from_secs(150), check("Antigravity"))
        .await
        .map_err(|_| failed("Antigravity timeout"))?
}
