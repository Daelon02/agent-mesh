#[cfg(feature = "live-mcp")]
mod live_mcp;
mod screens;
use super::*;
use graph::{Board, Camera, Graph};
use iced::Vector;
use iced_runtime::UserInterface;
use orchestrator::{ApprovalDecision, PendingApproval};
use providers::{AgentProvider, CancellationToken, ChatRequest, ProviderHealth, StreamOutput};
use storage::{MeshRepository, SqliteRepository};
use uuid::Uuid;

const A: AgentId = AgentId(Uuid::from_u128(1));
const B: AgentId = AgentId(Uuid::from_u128(2));
const C: AgentId = AgentId(Uuid::from_u128(3));
const CHAT: ChatId = ChatId(Uuid::from_u128(4));
const PEER: ChatId = ChatId(Uuid::from_u128(5));
const RUN: RunId = RunId(Uuid::from_u128(6));
fn message(id: u128, chat_id: ChatId, content: &str) -> ChatMessage {
    ChatMessage {
        id: MessageId(Uuid::from_u128(id)),
        chat_id,
        content: content.into(),
        created_at: id as i64,
        role: MessageRole::Assistant,
        origin: MessageOrigin::Direct,
        model_used: None,
    }
}
fn agent(id: AgentId, ws: WorkspaceId, name: &str, x: f32) -> AgentConfig {
    AgentConfig {
        verification_gate: None,
        fan_in_policy: Default::default(),
        id,
        workspace_id: ws,
        name: name.into(),
        provider_kind: if id == B {
            ProviderKind::ChatGpt
        } else if id == C {
            ProviderKind::ClaudeDesktop
        } else {
            ProviderKind::Antigravity
        },
        auth_mode: if id == C {
            AuthMode::Subscription {
                session: SessionState::Ready,
            }
        } else if id != A {
            AuthMode::OAuth {
                account_key: id.to_string(),
                session: SessionState::Ready,
            }
        } else {
            AuthMode::LocalDesktop {
                endpoint: None,
                session: SessionState::Ready,
            }
        },
        selected_model: Some(ModelId("demo".into())),
        node_target: NodeTarget::Local,
        system_prompt: String::new(),
        canvas_x: x,
        canvas_y: 0.,
        created_at: 1,
    }
}
fn approval() -> PendingApproval {
    PendingApproval {
        source_message_id: MessageId(Uuid::from_u128(10)),
        edge_id: EdgeId(Uuid::from_u128(11)),
        source_chat_id: CHAT,
        source_agent_id: A,
        target_agent_id: B,
        hop: 0,
    }
}
#[test]
fn live_deltas_are_run_scoped_and_replaced_by_authoritative_commit() {
    let mut f = Feed::default();
    f.data.history.insert(CHAT, vec![]);
    let second = RunId(Uuid::from_u128(9));
    for (run_id, chat_id, part) in [
        (RUN, CHAT, "Hello"),
        (second, PEER, "Other"),
        (RUN, CHAT, "!"),
    ] {
        assert!(!f.apply(Some(Event::MessageDelta {
            run_id,
            chat_id,
            text: part.into()
        })));
    }
    assert_eq!(f.drafts[&RUN].received, "Hello!");
    let event = Event::MessageCommitted {
        run_id: RUN,
        message: Arc::new(message(10, CHAT, "Final")),
    };
    f.apply(Some(event.clone()));
    f.apply(Some(event));
    assert_eq!(f.data.history[&CHAT].len(), 1);
    assert_eq!(f.data.history[&CHAT][0].content, "Final");
    assert!(!f.drafts.contains_key(&RUN));
    assert_eq!(f.drafts[&second].received, "Other");
    f.apply(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: PEER,
        run_id: second,
        state: RunState::Cancelled,
    }));
    assert!(f.drafts.is_empty());
}

#[test]
fn approval_events_are_idempotent() {
    let mut f = Feed::default();
    let approval = approval();
    for _ in 0..2 {
        f.apply(Some(Event::PendingApprovalCreated { approval }));
    }
    assert_eq!(f.data.graph.pending_approvals, [approval]);
    f.apply(Some(Event::PendingApprovalResolved {
        approval,
        decision: ApprovalDecision::Rejected,
    }));
    assert!(f.data.graph.pending_approvals.is_empty());
}

struct Factory;
struct Echo(ProviderKind, AuthChannel);
impl orchestrator::ProviderFactory for Factory {
    fn resolve(&self, a: &AgentConfig) -> AppResult<Arc<dyn AgentProvider>> {
        Ok(Arc::new(Echo(a.provider_kind, a.auth_mode.channel())))
    }
}
#[async_trait::async_trait]
impl AgentProvider for Echo {
    fn provider_kind(&self) -> ProviderKind {
        self.0
    }
    fn auth_channel(&self) -> AuthChannel {
        self.1
    }
    async fn open_login_browser(&self) -> AppResult<()> {
        Ok(())
    }
    async fn logout(&self) -> AppResult<()> {
        Ok(())
    }
    async fn usage(&self) -> AppResult<providers::usage::Usage> {
        use providers::usage::{Limit, Remaining, Usage};
        Ok(Usage {
            plan: Some("Pro".into()),
            limits: vec![
                Limit {
                    label: "5 hour".into(),
                    left: Remaining::Percent(78.),
                    reset: Some("in 1h 24m".into()),
                },
                Limit {
                    label: "Weekly".into(),
                    left: Remaining::Percent(35.),
                    reset: Some("in 3d 4h".into()),
                },
            ],
            credits: Some(0.),
        })
    }
    async fn list_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        Ok(vec![ModelDescriptor {
            provider_kind: self.0,
            auth_channel: self.1,
            model_id: ModelId("demo".into()),
            display_name: "Demo".into(),
            tier_hint: None,
        }])
    }
    async fn health(&self) -> ProviderHealth {
        ProviderHealth::Ready
    }
    async fn stream_reply(&self, r: ChatRequest, _: CancellationToken) -> AppResult<StreamOutput> {
        Ok(StreamOutput {
            api_usage: None,
            external_thread_id: None,
            full_text: r.prompt,
        })
    }
}
async fn fixture() -> AppResult<(MeshOrchestrator, Selection)> {
    let r = Arc::new(SqliteRepository::connect_and_migrate("sqlite::memory:").await?);
    let engine = MeshOrchestrator::new(r.clone(), Arc::new(Factory));
    let one = engine.create_workspace("Research").await?.id;
    let two = engine.create_workspace("Publishing").await?.id;
    for a in [
        agent(A, one, "Researcher", 0.),
        agent(B, one, "Reviewer", 320.),
        agent(C, two, "Editor", 0.),
    ] {
        engine.create_agent(&a).await?;
    }
    let edge = engine.create_edge(A, B, EdgeMode::Manual, None).await?;
    engine
        .create_edge(B, C, EdgeMode::Auto { max_hops: 3 }, None)
        .await?;
    for (id, agent_id, title) in [(CHAT, A, "Launch brief"), (PEER, B, "Review notes")] {
        r.create_chat(&ChatThread {
            id,
            agent_id,
            title: title.into(),
            external_thread_id: None,
            created_at: 1,
        })
        .await?;
    }
    let mut q = message(9, CHAT, "What should we prioritize for the pilot?");
    q.role = MessageRole::User;
    let source = message(
        10,
        CHAT,
        "Start with a small customer cohort. Track weekly retention and time to first value.",
    );
    let mut target = message(12, PEER, &source.content);
    target.role = MessageRole::User;
    target.origin = MessageOrigin::Forwarded {
        source_message_id: source.id,
        source_edge_id: edge.id,
    };
    for m in [
        q,
        source,
        target,
        message(13, PEER, "I would add a feedback session in week two."),
    ] {
        assert!(r.insert_message(&m).await?);
    }
    Ok((
        engine,
        Selection {
            project: Some(one),
            agent: Some(A),
            chat: Some(CHAT),
            split: Some(PEER),
        },
    ))
}

#[tokio::test]
async fn manual_delivery_uses_the_visible_peer_even_with_a_newer_chat() -> AppResult<()> {
    let (engine, s) = fixture().await?;
    let newer = engine.create_chat(B, "Newer conversation").await?;
    engine.send_user_message(CHAT, "Follow-up").await?;
    engine.wait_idle().await;
    let data = Data::load(&engine, s).await?;
    let source = data.history[&CHAT]
        .last()
        .ok_or_else(|| AppError::NotFound("reply".into()))?;
    let edge = data
        .graph
        .edges
        .iter()
        .find(|e| e.source_agent_id == A)
        .ok_or_else(|| AppError::NotFound("edge".into()))?;
    let action = Action::Forward(
        source.id,
        edge.id,
        data.visible_target(edge.target_agent_id),
    );
    action
        .run(engine.clone(), std::env::temp_dir(), UiLanguage::English)
        .await?;
    engine.wait_idle().await;
    assert!(engine.list_messages(newer.id).await?.is_empty());
    assert_eq!(engine.list_messages(PEER).await?.len(), 4);
    assert_eq!(engine.message_links(CHAT).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn lag_reloads_both_histories_links_and_graph() -> AppResult<()> {
    let (engine, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    app.selection = s;
    app.feed.apply(Some(Event::MessageDelta {
        chat_id: CHAT,
        run_id: RUN,
        text: "partial".into(),
    }));
    app.feed.data.graph.pending_approvals.push(approval());
    let _task = app.update(Msg::Event(None));
    assert!(app.loading && app.feed.drafts.is_empty());
    let restored = Data::load(&engine, app.selection).await?;
    let _done = app.update(Msg::Loaded(Ok(Arc::new(restored))));
    let d = &app.feed.data;
    assert!(d.graph.pending_approvals.is_empty());
    assert_eq!((d.graph.nodes.len(), d.graph.edges.len()), (3, 2));
    assert_eq!(d.history[&CHAT].len(), 2);
    assert_eq!(d.history[&PEER].len(), 2);
    let link = d.links[&MessageId(Uuid::from_u128(10))][0];
    assert_eq!((link.source_chat, link.target_chat), (CHAT, PEER));
    assert_eq!(d.links[&link.target], [link]);
    Ok(())
}

#[tokio::test]
async fn camera_roundtrip_zoom_anchor_hit_testing_and_project_switch() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let d = Data::load(&e, s).await?;
    let mut g = Graph::default();
    let cam = Camera {
        pan: Vector::new(81., -37.),
        scale: 1.6,
    };
    let p = Point::new(361., 48.);
    let screen = cam.screen(p);
    assert!(cam.world(screen).distance(p) < 0.001);
    let zoomed = cam.zoom(screen, 0.48);
    assert!(zoomed.world(screen).distance(p) < 0.001);
    let all = Board::new(UiLanguage::English, &d, &g);
    assert_eq!(all.positions.len(), 3);
    assert_eq!(all.hit(zoomed, screen), Some(B));
    assert_eq!(all.hit(cam, cam.screen(Point::new(260., 40.))), None);
    let ws = s
        .project
        .ok_or_else(|| AppError::NotFound("project".into()))?;
    g.switch(GraphScope::Project(ws));
    let local = Board::new(UiLanguage::English, &d, &g);
    assert_eq!(local.positions.len(), 2);
    assert!(!local.positions.contains_key(&C));
    assert_eq!(
        d.graph
            .edges
            .iter()
            .filter(|edge| g.visible(edge.workspace_id))
            .count(),
        1
    );
    g.switch(GraphScope::AllProjects);
    assert!(g.visible(None));
    assert!(g.visible(Some(ws)));
    Ok(())
}

#[tokio::test]
async fn canvas_click_opens_agent_and_only_release_writes_project_coordinates() -> AppResult<()> {
    use iced::{
        mouse::{Button, Cursor, Event},
        widget::canvas::{self, Program},
    };
    let (engine, s) = fixture().await?;
    let data = Data::load(&engine, s).await?;
    let cam = Camera {
        scale: 1.5,
        pan: Vector::new(15., 10.),
    };
    let g = Graph {
        camera: Some(cam),
        ..Graph::default()
    };
    let board = Board::new(UiLanguage::English, &data, &g);
    let bounds = iced::Rectangle::new(Point::new(10., 85.), Size::new(1500., 750.));
    let local = cam.screen(board.positions[&C] + Vector::new(30., 20.));
    let start = bounds.position() + Vector::new(local.x, local.y);
    let end = start + Vector::new(60., 30.);
    let point = cam.screen(Point::new(266., 32.));
    let edge = board
        .edge_at(cam, point)
        .ok_or_else(|| AppError::Graph("curve miss".into()))?;
    assert!(data
        .graph
        .edges
        .iter()
        .any(|e| e.id == edge && e.source_agent_id == A));
    assert_eq!(board.edge_at(cam, cam.screen(Point::new(266., 70.))), None);
    let mut state = graph::Gesture::default();
    let mut input = |event, p| {
        board
            .update(
                &mut state,
                &canvas::Event::Mouse(event),
                bounds,
                Cursor::Available(p),
            )
            .and_then(|a| a.into_inner().0)
    };
    assert!(input(Event::ButtonPressed(Button::Left), start).is_none());
    assert!(matches!(
        input(Event::ButtonReleased(Button::Left), start),
        Some(Msg::Node(C))
    ));
    assert!(input(Event::ButtonPressed(Button::Left), start).is_none());
    assert!(matches!(
        input(Event::CursorMoved { position: end }, end),
        Some(Msg::Camera(_))
    ));
    let Some(Msg::Move(id, p)) = input(Event::ButtonReleased(Button::Left), end) else {
        return Err(AppError::Graph("missing move".into()));
    };
    assert_eq!(id, C);
    Action::Position(id, p)
        .run(engine.clone(), std::env::temp_dir(), UiLanguage::English)
        .await?;
    let saved = engine.get_agent(C).await?;
    assert_eq!((saved.canvas_x, saved.canvas_y), (40., 20.));
    Ok(())
}

#[tokio::test]
async fn subscription_and_oauth_form_defaults_and_edit_preserve_account() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.feed.replace(Data::load(&e, s).await?);
    for kind in [
        ProviderKind::ChatGpt,
        ProviderKind::Gemini,
        ProviderKind::ClaudeDesktop,
        ProviderKind::Antigravity,
    ] {
        let _ = app.update(Msg::Open(Dialog::Agent(None)));
        let _ = app.update(Msg::Provider(kind));
        let _ = app.update(Msg::Name("Test".into()));
        let form = app
            .form
            .as_ref()
            .ok_or_else(|| AppError::NotFound("form".into()))?;
        let Action::Agent(a, true) = form.submit(&app.feed.data)? else {
            return Err(AppError::Validation("expected creation".into()));
        };
        if kind == ProviderKind::Antigravity {
            assert_eq!(a.auth_mode.channel(), AuthChannel::LocalDesktop);
        } else if matches!(kind, ProviderKind::Gemini | ProviderKind::ClaudeDesktop) {
            assert!(matches!(
                a.auth_mode,
                AuthMode::Subscription {
                    session: SessionState::Disconnected
                }
            ));
        } else {
            assert!(
                matches!(a.auth_mode,AuthMode::OAuth{account_key,..} if account_key==a.id.to_string())
            );
        }
    }
    let edit = Form::new(Dialog::Agent(Some(B)), &app.feed.data);
    let Action::Agent(a, false) = edit.submit(&app.feed.data)? else {
        return Err(AppError::Validation("expected edit".into()));
    };
    assert_eq!(a.auth_mode, e.get_agent(B).await?.auth_mode);
    Ok(())
}

#[tokio::test]
async fn login_updates_models_and_prevents_duplicate_browser_windows() -> AppResult<()> {
    let (engine, s) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.engine = Some(engine.clone());
    app.feed.replace(Data::load(&engine, s).await?);
    let mut a = engine.get_agent(B).await?;
    if let AuthMode::OAuth { session, .. } = &mut a.auth_mode {
        *session = SessionState::Disconnected;
    }
    engine.update_agent(&a).await?;
    let _ = app.update(Msg::Run(Action::Login(B)));
    let _ = app.update(Msg::Run(Action::Login(B)));
    assert_eq!(app.signing_in.len(), 1);
    let result = Action::Login(B)
        .run(engine.clone(), dir.path().to_owned(), UiLanguage::English)
        .await?;
    let _ = app.update(Msg::LoginDone(B, Ok(result)));
    assert!(app.signing_in.is_empty());
    assert!(matches!(
        engine.get_agent(B).await?.auth_mode,
        AuthMode::OAuth {
            session: SessionState::Ready,
            ..
        }
    ));
    assert_eq!(engine.load_cached_models(B).await?.len(), 1);
    assert!(app
        .notice
        .as_ref()
        .is_some_and(|(text, _)| text.contains("signed in")));
    let result = Action::Login(C)
        .run(engine.clone(), dir.path().to_owned(), UiLanguage::English)
        .await?;
    assert!(matches!(result, Effect::Notice(_)));
    assert_eq!(
        engine.load_cached_models(C).await?[0].auth_channel,
        AuthChannel::Subscription
    );
    render(&app, 1060, 690)?;
    Ok(())
}

#[tokio::test]
async fn startup_uses_the_supplied_directory_and_reopens_database() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("тест # 20%");
    let _logs = telemetry::init(&path.join("logs"))?;
    let e = data::connect(&path).await?;
    let ws = e.create_workspace("Local").await?;
    assert!(path.join("agent_mesh.db").is_file());
    drop(e);
    let e = data::connect(&path).await?;
    assert_eq!(e.get_workspace(ws.id).await?, ws);
    for file in ["info.log", "warning.log", "error.log"] {
        assert!(path.join("logs").join(file).is_file());
        data::log_tail(path.clone(), file, 50).await?;
    }
    Ok(())
}

fn render(app: &App, w: u32, h: u32) -> AppResult<()> {
    capture(app, w, h, "")
}

fn capture(app: &App, w: u32, h: u32, name: &str) -> AppResult<()> {
    use iced_widget::graphics::Viewport;
    let size = Size::new(w as f32, h as f32);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    let theme = view::theme(app.settings.values.theme_preset);
    ui.draw(
        &mut renderer,
        &theme,
        &iced_widget::core::renderer::Style {
            text_color: theme.palette().text,
        },
        iced::mouse::Cursor::Unavailable,
    );
    assert!(!renderer.layers().is_empty());
    let mut pix =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| AppError::Validation("pixmap".into()))?;
    let mut mask = tiny_skia::Mask::new(w, h).ok_or_else(|| AppError::Validation("mask".into()))?;
    renderer.draw(
        &mut pix.as_mut(),
        &mut mask,
        &Viewport::with_physical_size(Size::new(w, h), 1.),
        &[iced::Rectangle::with_size(size)],
        theme.palette().background,
    );
    // The software compositor uses BGRA. Ensure content is visible below the header.
    if let Some(dir) = std::env::var_os("MESH_UI_SNAPSHOTS").filter(|_| !name.is_empty()) {
        for px in pix.data_mut().as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        pix.save_png(PathBuf::from(dir).join(format!("{name}.png")))
            .map_err(|err| AppError::Validation(err.to_string()))?;
    }
    let body = pix.pixels().iter().skip(65 * w as usize);
    assert!(body.filter(|p| p.green() > 100).count() > 500);
    Ok(())
}

#[tokio::test]
async fn headless_layout_all_tabs_and_dialog() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    render(&app, 1200, 750)?;
    app.feed.replace(Data::load(&e, s).await?);
    app.selection = s;
    app.feed.data.graph.pending_approvals.push(approval());
    render(&app, 1060, 690)?;
    app.feed.apply(Some(Event::RunProgress {
        chat_id: CHAT,
        run_id: RUN,
        stage: providers::ReplyStage::Waiting,
    }));
    render(&app, 1060, 690)?;
    app.feed.apply(Some(Event::MessageDelta {
        chat_id: CHAT,
        run_id: RUN,
        text: "Привіт! Тест стрімінгу.".into(),
    }));
    let _ = app.update(Msg::Tick);
    render(&app, 1060, 690)?;
    app.form = Some(Form::new(Dialog::Agent(Some(B)), &app.feed.data));
    render(&app, 1060, 690)?;
    app.form = None;
    app.tab = Tab::Graph;
    render(&app, 1200, 750)?;
    app.tab = Tab::Logs;
    render(&app, 1060, 690)?;
    Ok(())
}

#[test]
fn live_status_and_unicode_reveal_survive_commit_and_snapshot() {
    use providers::ReplyStage;
    let mut feed = Feed::default();
    feed.data.history.insert(CHAT, vec![]);
    feed.apply(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: CHAT,
        run_id: RUN,
        state: RunState::Streaming,
    }));
    assert!(feed.interval().is_some());
    assert_eq!(feed.drafts[&RUN].stage, ReplyStage::Preparing);
    assert!(!feed.apply(Some(Event::RunProgress {
        chat_id: CHAT,
        run_id: RUN,
        stage: ReplyStage::Thinking
    })));
    assert_eq!(feed.drafts[&RUN].stage, ReplyStage::Thinking);
    let text = "👩‍💻 Вітаю! Продовження зʼявиться поступово.";
    feed.apply(Some(Event::MessageDelta {
        chat_id: CHAT,
        run_id: RUN,
        text: text.into(),
    }));
    assert_eq!(feed.drafts[&RUN].stage, ReplyStage::Writing);
    assert!(feed.drafts[&RUN].visible().is_empty());
    feed.tick();
    assert_eq!(feed.drafts[&RUN].visible(), "👩‍💻");
    let final_message = Arc::new(message(71, CHAT, &format!("{text} Готово.")));
    feed.apply(Some(Event::MessageCommitted {
        run_id: RUN,
        message: Arc::clone(&final_message),
    }));
    feed.apply(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: CHAT,
        run_id: RUN,
        state: RunState::Completed,
    }));
    feed.replace(feed.data.clone());
    assert!(!feed.data.active(CHAT));
    assert_eq!(feed.displayed(&final_message), "👩‍💻");
    assert_eq!(feed.data.history[&CHAT][0].content, final_message.content);
    for _ in 0..50 {
        feed.tick();
    }
    assert_eq!(feed.displayed(&final_message), final_message.content);
    assert!(feed.interval().is_none());
}

#[test]
fn final_only_reply_animates_and_lag_clears_pending_frames() {
    let mut feed = Feed::default();
    feed.data.history.insert(CHAT, vec![]);
    let m = Arc::new(message(71, CHAT, "A reply without any deltas."));
    feed.apply(Some(Event::MessageCommitted {
        run_id: RUN,
        message: Arc::clone(&m),
    }));
    feed.tick();
    assert!(!feed.displayed(&m).is_empty() && feed.displayed(&m).len() < m.content.len());
    assert!(feed.apply(None));
    assert_eq!(feed.displayed(&m), m.content);
    assert!(feed.interval().is_none());
}

#[tokio::test]
async fn login_progress_only_updates_the_current_attempt() -> AppResult<()> {
    let (engine, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.feed.replace(Data::load(&engine, s).await?);
    app.engine = Some(engine);
    let _ = app.update(Msg::Run(Action::Login(C)));
    assert_eq!(app.signing_in[&C].stage, LoginStage::CheckingClient);
    let progress = Msg::Event(Some(Event::LoginProgress {
        agent_id: C,
        stage: LoginStage::DownloadPercent(24),
    }));
    let _ = app.update(progress.clone());
    assert_eq!(app.signing_in[&C].stage, LoginStage::DownloadPercent(24));
    assert!(!app.loading);
    let _ = app.update(Msg::LoginDone(C, Ok(Effect::Reload)));
    let _ = app.update(progress);
    assert!(app.signing_in.is_empty());
    Ok(())
}

#[tokio::test]
async fn import_dialog_search_keeps_selection_and_opens_the_imported_copy() -> AppResult<()> {
    use import::Input::*;
    use storage::history::{Archive, Source};
    let (engine, s) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.feed.replace(Data::load(&engine, s).await?);
    app.engine = Some(engine.clone());
    let path = dir.path().join("conversations.json");
    std::fs::write(
        &path,
        r#"[{"uuid":"a","name":"Перша","chat_messages":[{"sender":"human","text":"Hello"}]},{"uuid":"b","name":"Друга","chat_messages":[{"sender":"human","text":"Question"}]}]"#,
    )?;
    let archive = Arc::new(Archive::from_files(Source::Claude, vec![path]).await?);
    let _ = app.update(Msg::Import(Open(C)));
    let key = app
        .picker
        .as_ref()
        .ok_or_else(|| AppError::NotFound("picker".into()))?
        .key;
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::Import(Loaded(key, Ok(Some(Arc::clone(&archive))))));
    let _ = app.update(Msg::Import(Toggle(1)));
    let _ = app.update(Msg::Import(Search("ПЕРША".into())));
    let picker = app
        .picker
        .as_ref()
        .ok_or_else(|| AppError::NotFound("picker".into()))?;
    assert_eq!(picker.matches, [0]);
    assert!(picker.selected.contains(&1));
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::Import(Save));
    let result = Arc::new(engine.import_chats(C, &archive, &[1]).await?);
    let id = result.opened;
    let _ = app.update(Msg::Import(Imported(archive, Ok(result))));
    assert!(app.picker.is_none());
    assert_eq!(app.selection.chat, Some(id));
    assert_eq!(engine.get_chat(id).await?.title, "Друга");
    Ok(())
}

#[tokio::test]
async fn chat_directory_switches_owner_and_model_across_projects() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    let folder = ChatGroup::Folder("Website".into());
    let editor = e.create_chat(C, "Homepage headlines").await?;
    e.change_chat(editor.id, ChatChange::Group(folder.clone()))
        .await?;
    e.change_chat(
        editor.id,
        ChatChange::Model(Some(ModelId("Claude Sonnet".into()))),
    )
    .await?;
    e.change_chat(PEER, ChatChange::Group(folder)).await?;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.change_chat(PEER, ChatChange::Model(Some(ModelId("GPT-5".into()))))
        .await?;
    for title in ["Competitor research", "Design review", "Editorial calendar"] {
        e.create_chat(A, title).await?;
    }
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    s.chat = Some(PEER);
    s.agent = Some(B);
    s.split = None;
    let data = Data::load(&e, s).await?;
    assert_eq!(data.chats[data.pinned[0]].id, PEER);
    let group = data
        .groups
        .iter()
        .find(|g| g.name == "Website")
        .ok_or_else(|| AppError::NotFound("folder".into()))?;
    assert_eq!(group.rows.len(), 2);
    assert_eq!(data.model(PEER), Some(&ModelId("GPT-5".into())));
    let _ = app.update(Msg::Loaded(Ok(Arc::new(data))));
    let _ = app.update(Msg::Paste(PEER, "Can we try another headline?".into()));
    render(&app, 1220, 760)?;
    let _ = app.update(Msg::Open(Dialog::Organize(
        PEER,
        iced::Rectangle {
            x: 273.,
            y: 234.,
            width: 30.,
            height: 30.,
        },
    )));
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::Close);
    let _ = app.update(Msg::ChooseChat(editor.id));
    assert_eq!(app.selection.agent, Some(C));
    assert_eq!(
        app.selection.project,
        Some(e.get_agent(C).await?.workspace_id)
    );
    let next = Data::load(&e, app.selection).await?;
    assert_eq!(
        next.model(editor.id),
        Some(&ModelId("Claude Sonnet".into()))
    );
    let _ = app.update(Msg::Loaded(Ok(Arc::new(next))));
    let _ = app.update(Msg::ChooseAgent(B));
    assert_eq!(app.selection.chat, Some(PEER));
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(
            &e,
            Selection {
                split: Some(CHAT),
                ..s
            },
        )
        .await?,
    ))));
    render(&app, 1060, 690)?;
    Ok(())
}

#[tokio::test]
async fn pin_folder_and_thread_model_survive_session_change_and_restart() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let e = data::connect(dir.path()).await?;
    let ws = e.create_workspace("Local").await?;
    e.create_agent(&agent(B, ws.id, "Writer", 0.)).await?;
    let first = e.create_chat(B, "Outline").await?.id;
    let other = e.create_chat(B, "Notes").await?.id;
    let model = ModelId("selected".into());
    let folder = ChatGroup::Folder("Website".into());
    e.change_chat(first, ChatChange::Model(Some(model.clone())))
        .await?;
    e.change_chat(first, ChatChange::Group(folder.clone()))
        .await?;
    e.change_chat(first, ChatChange::Pin(true)).await?;
    let mut a = e.get_agent(B).await?;
    if let AuthMode::OAuth { session, .. } = &mut a.auth_mode {
        *session = SessionState::Expired;
    }
    e.update_agent(&a).await?;
    drop(e);

    let e = data::connect(dir.path()).await?;
    let d = Data::load(&e, Selection::default()).await?;
    assert_eq!(d.pinned.len(), 1);
    assert_eq!(d.chats[d.pinned[0]].id, first);
    assert_eq!(d.prefs[&first].group, folder);
    assert_eq!(d.model(first), Some(&model));
    assert_eq!(d.model(other), Some(&ModelId("demo".into())));
    Ok(())
}

#[tokio::test]
async fn pin_moves_are_relative_and_persist_across_restart() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let e = data::connect(dir.path()).await?;
    let ws = e.create_workspace("Workspace").await?;
    e.create_agent(&agent(B, ws.id, "Writer", 0.)).await?;
    let a = e.create_chat(B, "A").await?.id;
    let b = e.create_chat(B, "B").await?.id;
    let c = e.create_chat(B, "C").await?.id;
    let d = e.create_chat(B, "D").await?.id;
    for id in [a, b, c] {
        e.change_chat(id, ChatChange::Pin(true)).await?;
    }
    async fn pins(e: &MeshOrchestrator) -> AppResult<Vec<ChatId>> {
        let data = Data::load(e, Selection::default()).await?;
        Ok(data.pinned.iter().map(|&i| data.chats[i].id).collect())
    }
    assert_eq!(pins(&e).await?, [a, b, c]);
    e.change_chat(a, ChatChange::PinAfter(c)).await?;
    assert_eq!(pins(&e).await?, [b, c, a]);
    e.change_chat(a, ChatChange::PinBefore(c)).await?;
    e.change_chat(d, ChatChange::PinAfter(b)).await?;
    assert_eq!(pins(&e).await?, [b, d, a, c]);
    e.change_chat(d, ChatChange::Pin(false)).await?;
    assert!(matches!(
        e.change_chat(b, ChatChange::PinBefore(d)).await,
        Err(AppError::NotFound(_))
    ));
    e.change_chat(b, ChatChange::PinBefore(c)).await?;
    e.change_chat(d, ChatChange::Pin(true)).await?;
    e.rename_chat(a, "Renamed").await?;
    drop(e);
    let e = data::connect(dir.path()).await?;
    assert_eq!(pins(&e).await?, [a, b, c, d]);
    Ok(())
}

// The 28px directory tabs and 7px gap sit above all scrollable rows.
const FILTER_OFFSET: f32 = 35.;
fn sidebar_point(x: f32, y: f32) -> Point {
    Point::new(x, y + FILTER_OFFSET)
}

fn gesture(app: &App, start: Point, end: Point) -> Vec<Msg> {
    use iced::mouse::{Button, Cursor, Event::*};
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(
        app.view(),
        Size::new(1060., 690.),
        Default::default(),
        &mut renderer,
    );
    let mut messages = Vec::new();
    for (point, event) in [
        (start, ButtonPressed(Button::Left)),
        (end, CursorMoved { position: end }),
        (end, ButtonReleased(Button::Left)),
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
}

async fn open_chat_menu(app: &mut App, button: Point, expected: ChatId) -> AppResult<()> {
    use iced::futures::StreamExt;
    use iced_runtime::{task::into_stream, Action as RuntimeAction};
    let menu = gesture(app, button, button);
    assert!(matches!(menu.as_slice(), [Msg::Options(id, _)] if *id == expected));
    let mut actions = into_stream(app.update(menu[0].clone()))
        .ok_or_else(|| AppError::NotFound("Menu task".into()))?;
    if let Some(RuntimeAction::Widget(mut op)) = actions.next().await {
        let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
        let mut ui = UserInterface::build(
            app.view(),
            Size::new(1060., 690.),
            Default::default(),
            &mut renderer,
        );
        ui.operate(&renderer, op.as_mut());
        let _ = op.finish();
    }
    let Some(RuntimeAction::Output(Msg::Open(Dialog::Organize(id, anchor)))) = actions.next().await
    else {
        return Err(AppError::NotFound("Chat menu anchor".into()));
    };
    assert_eq!(id, expected);
    assert!(anchor.contains(button));
    let _ = app.update(Msg::Open(Dialog::Organize(expected, anchor)));

    Ok(())
}

#[tokio::test]
async fn mouse_drags_pins_and_groups_without_opening_the_chat() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    s.split = None;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.change_chat(CHAT, ChatChange::Pin(true)).await?;
    let empty = e.get_agent(C).await?.workspace_id;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    // Logical coordinates in the 1060 x 690 minimum-size layout.
    capture(&app, 1060, 690, "pins")?;
    let top = sidebar_point(118., 143.);
    let second = sidebar_point(118., 177.);
    assert!(matches!(
        gesture(&app, top, sidebar_point(120., 144.)).as_slice(),
        [Msg::ChooseChat(PEER)]
    ));
    assert!(matches!(
        gesture(&app, top, sidebar_point(118., 185.)).as_slice(),
        [Msg::DropChat(PEER, ChatChange::PinAfter(CHAT))]
    ));
    assert!(matches!(
        gesture(&app, second, sidebar_point(118., 135.)).as_slice(),
        [Msg::DropChat(CHAT, ChatChange::PinBefore(PEER))]
    ));
    assert!(gesture(&app, top, sidebar_point(540., 143.)).is_empty());
    let drop = gesture(&app, sidebar_point(118., 290.), sidebar_point(118., 359.));
    assert!(
        matches!(drop.as_slice(), [Msg::DropChat(PEER,ChatChange::Group(ChatGroup::Project(ws)))] if *ws==empty)
    );
    let button = sidebar_point(288., 143.);
    open_chat_menu(&mut app, button, PEER).await?;
    let pin = sidebar_point(317., 246.);
    assert!(matches!(
        gesture(&app, pin, pin).as_slice(),
        [Msg::Pin(PEER, false)]
    ));
    assert!(matches!(gesture(&app, top, top).as_slice(), [Msg::Close]));
    Ok(())
}

#[tokio::test]
async fn claude_browser_can_be_cancelled_without_waiting_for_a_plan() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.feed.replace(Data::load(&e, s).await?);
    app.engine = Some(e);
    let _login = app.update(Msg::Run(Action::Login(C)));
    assert!(app
        .notice
        .as_ref()
        .is_some_and(|(text, _)| text.contains("Claude Free")));
    let _ = app.update(Msg::Event(Some(Event::LoginProgress {
        agent_id: C,
        stage: LoginStage::Browser,
    })));
    let handle = app.signing_in[&C].handle.clone();
    assert!(!handle.is_aborted());
    let _ = app.update(Msg::CancelLogin(C));
    assert!(handle.is_aborted());
    assert!(app.signing_in.is_empty());
    let _ = app.update(Msg::LoginDone(C, Ok(Effect::Notice("stale".into()))));
    assert!(app.notice.is_none());
    let _retry = app.update(Msg::Run(Action::Login(C)));
    assert!(!app.signing_in[&C].handle.is_aborted());
    Ok(())
}

#[tokio::test]
async fn sidebar_order_pins_and_labels_survive_reopen_and_preserve_chat_owners() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let e = data::connect(dir.path()).await?;
    let a = e.create_workspace("First").await?.id;
    let b = e.create_workspace("Другий").await?.id;
    let c = e.create_workspace("Empty").await?.id;
    let first = ChatGroup::Project(a);
    let second = ChatGroup::Project(b);
    let empty = ChatGroup::Project(c);
    let folder = ChatGroup::Folder("work".into());
    e.create_agent(&agent(B, a, "Writer", 0.)).await?;
    let chat = e.create_chat(B, "Main").await?.id;
    let other = e.create_chat(B, "Notes").await?.id;
    let legacy = e.create_chat(B, "Matched by name").await?.id;
    e.change_chat(
        legacy,
        ChatChange::Group(ChatGroup::Folder("ДРУГИЙ".into())),
    )
    .await?;
    e.change_chat(other, ChatChange::Group(ChatGroup::Folder("Work".into())))
        .await?;
    e.change_chat(chat, ChatChange::Pin(true)).await?;
    let order = vec![
        (second.clone(), false),
        (folder.clone(), false),
        (first.clone(), false),
        (empty.clone(), false),
    ];
    e.save_project_order(&order).await?;
    for (key, target) in [
        (empty.clone(), Placement::Before(second.clone())),
        (first.clone(), Placement::Pinned),
        (folder.clone(), Placement::Pinned),
        (first.clone(), Placement::After(folder.clone())),
    ] {
        let d = Data::load(&e, Selection::default()).await?;
        let next = d
            .project_order(key, target)
            .ok_or_else(|| AppError::Validation("Missing move".into()))?;
        e.save_project_order(&next).await?;
    }
    e.rename_group(&second, "Огляд").await?;
    e.rename_group(&folder, "Work files").await?;
    assert!(e.rename_group(&first, "  ").await.is_err());
    assert!(e.rename_group(&first, "огляд").await.is_err());
    assert!(e
        .save_project_order(&[(first.clone(), true), (first.clone(), false)])
        .await
        .is_err());
    drop(e);
    let e = data::connect(dir.path()).await?;
    let data = Data::load(&e, Selection::default()).await?;
    let labels = data
        .groups
        .iter()
        .map(|g| (g.name.as_str(), g.pinned))
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            ("Work files", true),
            ("First", true),
            ("Empty", false),
            ("Огляд", false)
        ]
    );
    assert_eq!(data.chats[data.groups[3].rows[0]].id, legacy);
    assert_eq!(data.chats[data.groups[0].rows[0]].id, other);
    assert_eq!(data.chats[data.pinned[0]].id, chat);
    assert_eq!(e.get_chat(legacy).await?.agent_id, B);
    assert_eq!(e.get_workspace(b).await?.name, "Огляд");
    let unpin = data
        .project_order(folder.clone(), Placement::Projects)
        .ok_or_else(|| AppError::NotFound("folder".into()))?;
    e.save_project_order(&unpin).await?;
    e.delete_workspace(c).await?;
    let d = Data::load(&e, Selection::default()).await?;
    assert_eq!(d.groups[1].name, "Work files");
    assert!(!d.groups[1].pinned);
    assert!(!e.sidebar_projects().await?.iter().any(|g| g.key == empty));
    Ok(())
}

#[tokio::test]
async fn mouse_moves_project_headers_and_opens_their_own_menu() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    s.split = None;
    let key = ChatGroup::Project(e.get_agent(A).await?.workspace_id);
    let target = ChatGroup::Project(e.get_agent(C).await?.workspace_id);
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    capture(&app, 1060, 690, "groups")?;
    let first = sidebar_point(112., 222.);
    assert!(matches!(gesture(&app,first,first).as_slice(),[Msg::Expand(k,false)] if k==&key));
    assert!(
        matches!(gesture(&app,first,sidebar_point(112.,334.)).as_slice(),[Msg::MoveGroup(k,Placement::After(a))] if k==&key && a==&target)
    );
    assert!(
        matches!(gesture(&app,first,sidebar_point(112.,109.)).as_slice(),[Msg::MoveGroup(k,Placement::Pinned)] if k==&key)
    );
    assert!(gesture(&app, first, sidebar_point(650., 350.)).is_empty());
    let more = sidebar_point(288., 222.);
    assert!(matches!(gesture(&app,more,more).as_slice(),[Msg::GroupOptions(k,_)] if k==&key));
    let _ = app.update(Msg::Open(Dialog::GroupOptions(
        key.clone(),
        iced::Rectangle {
            x: 273.,
            y: 207. + FILTER_OFFSET,
            width: 30.,
            height: 30.,
        },
    )));
    render(&app, 1060, 690)?;
    let pin = sidebar_point(299., 297.);
    assert!(
        matches!(gesture(&app,pin,pin).as_slice(),[Msg::MoveGroup(k,Placement::Pinned)] if k==&key)
    );
    let form = Form::new(Dialog::RenameGroup(key), &app.feed.data);
    assert_eq!(form.name, "Research");
    Ok(())
}

// Carry the existing tooltip state into the menu and simulate a compositor that
// only repaints a narrow strip by the pointer.
fn check_menu_paint(
    app: &mut App,
    dialog: Dialog,
    cursor: Point,
    strip: iced::Rectangle,
) -> AppResult<()> {
    use iced::{mouse::Cursor, Rectangle};
    use iced_widget::graphics::Viewport;
    let (width, height) = (1060, 690);
    let size = Size::new(width as f32, height as f32);
    let viewport = Viewport::with_physical_size(Size::new(width, height), 1.);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let theme = view::theme(app.settings.values.theme_preset);
    let style = iced_widget::core::renderer::Style {
        text_color: theme.palette().text,
    };
    let mut ui = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    let pointer = Cursor::Available(cursor);
    let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: cursor });
    let _ = ui.update(
        std::slice::from_ref(&moved),
        pointer,
        &mut renderer,
        &mut iced::advanced::clipboard::Null,
        &mut Vec::new(),
    );
    ui.draw(&mut renderer, &theme, &style, pointer);
    let cache = ui.into_cache();
    let _ = app.update(Msg::Open(dialog));
    let mut pix = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| AppError::Validation("pixmap".into()))?;
    let mut mask =
        tiny_skia::Mask::new(width, height).ok_or_else(|| AppError::Validation("mask".into()))?;
    let mut reference = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    reference.draw(&mut renderer, &theme, &style, Cursor::Unavailable);
    renderer.draw(
        &mut pix.as_mut(),
        &mut mask,
        &viewport,
        &[Rectangle::with_size(size)],
        theme.palette().background,
    );
    let expected = pix.clone();
    let mut ui = UserInterface::build(app.view(), size, cache, &mut renderer);
    let _ = ui.update(
        &[moved],
        pointer,
        &mut renderer,
        &mut iced::advanced::clipboard::Null,
        &mut Vec::new(),
    );
    ui.draw(&mut renderer, &theme, &style, pointer);
    renderer.draw(
        &mut pix.as_mut(),
        &mut mask,
        &viewport,
        &[Rectangle::with_size(size)],
        theme.palette().background,
    );
    let different = |frame: &tiny_skia::Pixmap| {
        frame
            .pixels()
            .iter()
            .zip(expected.pixels())
            .filter(|(p, q)| p != q)
            .count()
    };
    let hover_changes = different(&pix);
    for _ in 0..12 {
        renderer.draw(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &[strip],
            theme.palette().background,
        );
    }
    let repaint_changes = different(&pix);
    assert_eq!(
        (hover_changes, repaint_changes),
        (0, 0),
        "Hover and partial redraws must not change an open menu"
    );
    drop(ui);
    drop(reference);
    let _ = app.update(Msg::Close);
    Ok(())
}

#[tokio::test]
async fn open_menus_hide_tooltips_and_survive_partial_repaints() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    s.split = None;
    let key = ChatGroup::Project(e.get_agent(A).await?.workspace_id);
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let anchor = |y| iced::Rectangle {
        x: 273.,
        y: y + FILTER_OFFSET,
        width: 30.,
        height: 30.,
    };
    // Tiny Skia can damage exactly the antialiased bounds of an ellipsis
    // behind the menu, including the half-pixel left edge.
    let strip = |y| iced::Rectangle {
        x: 281.5,
        y: y + FILTER_OFFSET,
        width: 13.,
        height: 58.,
    };
    check_menu_paint(
        &mut app,
        Dialog::Organize(PEER, anchor(128.)),
        sidebar_point(288., 143.),
        strip(174.),
    )?;
    check_menu_paint(
        &mut app,
        Dialog::GroupOptions(key, anchor(207.)),
        sidebar_point(288., 222.),
        strip(254.),
    )
}

async fn result_of(task: Task<Msg>) -> AppResult<Msg> {
    use iced::futures::StreamExt;
    use iced_runtime::{task::into_stream, Action};
    let mut stream = into_stream(task).ok_or_else(|| AppError::NotFound("task".into()))?;
    match stream.next().await {
        Some(Action::Output(msg)) => Ok(msg),
        _ => Err(AppError::NotFound("task result".into())),
    }
}

#[tokio::test]
async fn confirmed_deletion_follows_ownership_and_restores_a_valid_selection() -> AppResult<()> {
    let (engine, selection) = fixture().await?;
    let ws = selection
        .project
        .ok_or_else(|| AppError::NotFound("project".into()))?;
    let external = engine.create_chat(C, "External").await?;
    engine
        .change_chat(external.id, ChatChange::Group(ChatGroup::Project(ws)))
        .await?;
    engine
        .change_chat(PEER, ChatChange::Group(ChatGroup::Ungrouped))
        .await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    let project = Entity::Workspace(ws);
    let warning = app.feed.data.deletion_warning(UiLanguage::English, project);
    assert!(warning.contains("Agents: 2") && warning.contains("Chats: 2"));
    let _ = app.update(Msg::Open(Dialog::Remove(project)));
    let _ = app.update(Msg::Close);
    assert!(engine.get_workspace(ws).await.is_ok());
    for entity in [Entity::Chat(CHAT), Entity::Agent(A), project] {
        let _ = app.update(Msg::Open(Dialog::Remove(entity)));
        let done = result_of(app.update(Msg::Save)).await?;
        assert!(matches!(done, Msg::Done(Ok(Effect::Reload), true, _)));
        let loaded = result_of(app.update(done)).await?;
        let _ = app.update(loaded);
        assert!(app.form.is_none());
        assert!(app.feed.data.chat(CHAT).is_none());
        assert!(app.feed.data.chat(external.id).is_some());
        assert!(app.selection.split.is_none());
        if matches!(entity, Entity::Chat(_)) {
            assert_eq!(app.selection.chat, Some(PEER));
            assert_eq!(app.selection.agent, Some(B));
        }
    }
    assert!(app.feed.data.chat(PEER).is_none());
    assert_eq!(app.selection.agent, Some(C));
    assert_eq!(app.selection.chat, Some(external.id));
    assert_eq!(engine.get_chat(external.id).await?.agent_id, C);
    Ok(())
}

#[tokio::test]
async fn attachments_drop_preview_send_and_reopen() -> AppResult<()> {
    use attachments::Input;
    let (e, s) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let doc = dir.path().join("Нотатки.md");
    let png = dir.path().join("Example.png");
    std::fs::write(&doc, "Example file text")?;
    image::RgbImage::from_fn(96, 72, |x, y| image::Rgb([x as u8 * 2, 160, y as u8 * 3]))
        .save(&png)
        .map_err(|_| AppError::Validation("png".into()))?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(Msg::Attach(Input::Over(PEER)));
    let drop_file = |path| {
        attachments::event(
            iced::Event::Window(iced::window::Event::FileDropped(path)),
            iced::event::Status::Ignored,
            iced::window::Id::unique(),
        )
        .ok_or_else(|| AppError::NotFound("event".into()))
    };
    for path in [doc.clone(), png, doc] {
        let task = app.update(drop_file(path)?);
        let _ = app.update(Msg::Send(PEER));
        assert!(!app.busy_composers.contains(&PEER));
        let _ = app.update(result_of(task).await?);
    }
    let _ = app.update(Msg::Attach(Input::Remove(PEER, 2)));
    let draft = &app.attachments.drafts[&PEER];
    assert_eq!(draft.files.len(), 2);
    assert_eq!(draft.cards[0].name, "Нотатки.md");
    assert!(draft.cards[1].image.is_some());
    assert!(!app.attachments.drafts.contains_key(&CHAT));
    let mut request = ChatRequest::new("");
    request.attach(&draft.files);
    assert_eq!(request.images.len(), 1);
    assert!(request.prompt.contains("Example file text"));
    assert!(!request.prompt.contains(&*dir.path().to_string_lossy()));
    assert!(matches!(
        e.send_with_attachments(CHAT, "", draft.files.to_vec())
            .await,
        Err(AppError::Validation(_))
    ));
    render(&app, 1060, 690)?;
    let single = Selection {
        chat: Some(PEER),
        agent: Some(B),
        split: None,
        ..s
    };
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, single).await?))));
    render(&app, 1220, 760)?;
    verify_viewer(&mut app, viewer::Target::Draft(PEER, 1)).await?;
    let sent = result_of(app.update(Msg::Send(PEER))).await?;
    let _ = app.update(sent);
    assert!(!app.attachments.drafts.contains_key(&PEER));
    e.wait_idle().await;
    let data = Data::load(&e, single).await?;
    let message = &data.history[&PEER][2];
    assert!(message.content.is_empty());
    assert_eq!(data.attachments[&message.id].len(), 2);
    assert!(data.attachments[&message.id][1].image.is_some());
    assert!(data.history[&PEER][3].content.contains("Example file text"));
    let message_id = message.id;
    assert_eq!(
        e.attachment_text(message_id, 0).await?.as_deref(),
        Some("Example file text")
    );
    let branch = e.fork_chat(PEER, message_id).await?;
    let cloned = e.list_messages(branch.id).await?;
    assert_eq!(cloned.len(), 3);
    assert_eq!(e.attachment_previews(branch.id).await?.len(), 2);
    assert_eq!(
        e.attachment_image(cloned[2].id, 1).await?,
        e.attachment_image(message_id, 1).await?
    );
    app.feed.replace(data);
    render(&app, 1060, 690)?;
    capture(&app, 1060, 690, "images")?;
    let point = Point::new(1008., 288.);
    let click = gesture(&app, point, point);
    assert!(
        matches!(click.as_slice(),[Msg::Viewer(viewer::Input::Open(viewer::Target::Sent(id,1)))] if *id==message_id)
    );
    verify_viewer(&mut app, viewer::Target::Sent(message_id, 1)).await?;
    Ok(())
}
#[tokio::test]
async fn attachments_picker_and_paste_are_scoped_to_composer() -> AppResult<()> {
    use attachments::{Input, Source};
    let (engine, mut s) = fixture().await?;
    s.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&engine, s).await?))));
    capture(&app, 1060, 690, "editor")?;
    let plus = Point::new(362., 645.);
    assert!(matches!(
        gesture(&app, plus, plus).as_slice(),
        [Msg::Attach(Input::Begin(Some(CHAT), Source::Picker))]
    ));
    let _ = app.update(Msg::Paste(CHAT, "C:\\example.txt".into()));
    assert_eq!(
        composer::prompt(&app.feed.editors[&CHAT]),
        "C:\\example.txt"
    );
    assert!(app.attachments.drafts.is_empty());
    let _ = app.update(Msg::Paste(CHAT, String::new()));
    assert_eq!(app.attachments.drafts[&CHAT].loading, 1);
    let _ = app.update(Msg::Attach(Input::Loaded(
        CHAT,
        Err("Invalid image".into()),
    )));
    assert_eq!(app.attachments.drafts[&CHAT].loading, 0);
    assert!(app.notice.is_some());
    assert_eq!(
        composer::prompt(&app.feed.editors[&CHAT]),
        "C:\\example.txt"
    );
    Ok(())
}

async fn verify_viewer(app: &mut App, target: viewer::Target) -> AppResult<()> {
    use iced::futures::StreamExt;
    use iced::window::Mode;
    use iced_runtime::{task::into_stream, window::Action as Window, Action as Runtime};
    let id = iced::window::Id::unique();
    let task = app.update(Msg::Viewer(viewer::Input::Open(target)));
    let mut requests = into_stream(task).ok_or_else(|| AppError::NotFound("viewer".into()))?;
    let mut fullscreen = false;
    while let Some(action) = requests.next().await {
        match action {
            Runtime::Window(Window::GetOldest(reply)) => {
                let _ = reply.send(Some(id));
            }
            Runtime::Window(Window::GetMode(_, reply)) => {
                let _ = reply.send(Mode::Windowed);
            }
            Runtime::Output(msg) => {
                if let Some(mut effects) = into_stream(app.update(msg)) {
                    fullscreen = matches!(
                        effects.next().await,
                        Some(Runtime::Window(Window::SetMode(_, Mode::Fullscreen)))
                    );
                }
            }
            _ => {}
        }
    }
    assert!(fullscreen);
    assert!(
        matches!(app.viewer.as_ref().map(|v|&v.display),Some(viewer::Display::Full(p)) if p.width==96 && p.height==72)
    );
    render(app, 1060, 690)?;
    let size = Size::new(1060., 690.);
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let mut ui = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    let theme = view::theme(app.settings.values.theme_preset);
    let pointer = iced::mouse::Cursor::Available(Point::new(530., 360.));
    let mut draw = |wheel: f32| -> AppResult<usize> {
        if wheel != 0. {
            let mut messages = Vec::new();
            let (_, events) = ui.update(
                &[iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                    delta: iced::mouse::ScrollDelta::Lines { x: 0., y: wheel },
                })],
                pointer,
                &mut renderer,
                &mut iced::advanced::clipboard::Null,
                &mut messages,
            );
            assert_eq!(events, [iced::event::Status::Captured]);
            assert!(messages.is_empty());
        }
        ui.draw(
            &mut renderer,
            &theme,
            &iced_widget::core::renderer::Style {
                text_color: view::TEXT,
            },
            pointer,
        );
        let mut pix = tiny_skia::Pixmap::new(1060, 690)
            .ok_or_else(|| AppError::Validation("pixels".into()))?;
        let mut mask =
            tiny_skia::Mask::new(1060, 690).ok_or_else(|| AppError::Validation("mask".into()))?;
        renderer.draw(
            &mut pix.as_mut(),
            &mut mask,
            &iced_widget::graphics::Viewport::with_physical_size(Size::new(1060, 690), 1.),
            &[iced::Rectangle::with_size(size)],
            theme.palette().background,
        );
        Ok(pix.pixels().iter().filter(|p| p.green() == 160).count())
    };
    let fit = draw(0.)?;
    let larger = draw(1.)?;
    assert!(larger > fit && draw(-1.)? < larger);
    drop(ui);
    let mut close = into_stream(app.update(Msg::Viewer(viewer::Input::Close)))
        .ok_or_else(|| AppError::NotFound("restore".into()))?;
    assert!(matches!(
        close.next().await,
        Some(Runtime::Window(Window::SetMode(_, Mode::Windowed)))
    ));
    assert!(app.viewer.is_none());
    Ok(())
}

#[tokio::test]
async fn usage_indicators_show_connected_accounts_and_dismiss_outside() -> AppResult<()> {
    use limits::{Input, Source};
    let (e, mut s) = fixture().await?;
    s.agent = Some(B);
    s.chat = Some(PEER);
    s.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let sources = [Source::Codex, Source::Antigravity, Source::Claude];
    let report = Arc::new(e.agent_usage(A).await?);
    for source in sources {
        let key = app.limits.request_id(source)?;
        let _ = app.update(Msg::Limits(Input::Loaded(source, key, Ok(report.clone()))));
    }
    assert_eq!(
        app.limits
            .sources()
            .map(|(s, _)| s.name())
            .collect::<Vec<_>>(),
        ["Codex", "Antigravity", "Claude"]
    );
    assert!(app
        .limits
        .sources()
        .all(|(_, entry)| entry.fraction() == Some(0.35)));
    assert!(app.limits.panel.is_none());
    for (x, source) in [100., 185., 265.].into_iter().zip(sources) {
        let point = Point::new(x, 656.);
        assert!(matches!(gesture(&app,point,point).as_slice(),
            [Msg::Limits(Input::Open(s))] if *s == source));
    }
    let _ = app.update(Msg::Limits(Input::Open(Source::Codex)));
    render(&app, 1060, 690)?;
    let outside = Point::new(760., 365.);
    assert!(matches!(
        gesture(&app, outside, outside).as_slice(),
        [Msg::Limits(Input::Close)]
    ));
    let _ = app.update(Msg::Limits(Input::Close));
    let _ = app.update(Msg::Event(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: PEER,
        run_id: RUN,
        state: RunState::Completed,
    })));
    assert!(app.limits.request_id(Source::Codex).is_ok());
    assert!(app.limits.request_id(Source::Antigravity).is_err());
    assert!(app.limits.request_id(Source::Claude).is_err());
    Ok(())
}

#[tokio::test]
async fn antigravity_uses_one_signed_in_gemini_account_across_projects() -> AppResult<()> {
    use limits::Source;
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    for (n, existing) in [(80, A), (81, C)] {
        let mut gemini = e.get_agent(existing).await?;
        gemini.id = AgentId(Uuid::from_u128(n));
        gemini.provider_kind = ProviderKind::Gemini;
        gemini.auth_mode = AuthMode::Subscription {
            session: SessionState::Ready,
        };
        gemini.name = "Gemini".into();
        e.create_agent(&gemini).await?;
    }
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let key = app.limits.request_id(Source::Antigravity)?;
    assert_eq!(
        app.limits
            .sources()
            .filter(|(s, _)| *s == Source::Antigravity)
            .count(),
        1
    );
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    assert_eq!(key, app.limits.request_id(Source::Antigravity)?);
    for n in [80, 81] {
        e.logout_agent(AgentId(Uuid::from_u128(n))).await?;
    }
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    // The remaining bridge has not returned any quota data.
    assert!(!app
        .limits
        .sources()
        .any(|(src, _)| src == Source::Antigravity));
    Ok(())
}

#[tokio::test]
async fn completed_replies_refresh_offscreen_quotas_and_coalesce_pending_reads() -> AppResult<()> {
    use limits::{Input, Source};
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let key = app.limits.request_id(Source::Claude)?;
    let stale = Msg::Limits(Input::Loaded(Source::Claude, key, Err("old")));
    let _ = app.update(stale.clone());
    let event = |state| {
        Msg::Event(Some(Event::RunStateChanged {
            agent_id: C,
            chat_id: PEER,
            run_id: RUN,
            state,
        }))
    };
    let _ = app.update(event(RunState::Cancelled));
    assert!(app.limits.request_id(Source::Claude).is_err());
    app.loading = true; // Isolate the usage task from the conversation reload.
    let task = app.update(event(RunState::Completed));
    let first = app.limits.request_id(Source::Claude)?;
    let _ = app.update(event(RunState::Completed));
    assert_eq!(first, app.limits.request_id(Source::Claude)?);
    let next = app.update(result_of(task).await?);
    assert_ne!(first, app.limits.request_id(Source::Claude)?);
    let _ = app.update(result_of(next).await?);
    let _ = app.update(stale);
    assert!(app.limits.panel.is_none());
    assert!(app
        .limits
        .sources()
        .any(|(src, entry)| src == Source::Claude
            && !entry.loading()
            && entry.fraction() == Some(0.35)));
    let _ = app.update(Msg::Limits(Input::Open(Source::Claude)));
    let delayed = result_of(app.update(Msg::Limits(Input::Refresh))).await?;
    e.logout_agent(C).await?;
    app.dirty = false;
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(delayed);
    assert!(app.limits.panel.is_none());
    assert!(!app.limits.sources().any(|(src, _)| src == Source::Claude));
    Ok(())
}

#[tokio::test]
async fn old_image_falls_back_to_preview_and_cannot_reopen_after_esc() -> AppResult<()> {
    use iced::futures::StreamExt;
    use iced_runtime::{task::into_stream, Action as Runtime};
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let mut data = Data::load(&e, s).await?;
    let id = data.history[&CHAT][0].id;
    let preview = AttachmentPreview {
        name: "old.png".into(),
        size: 8,
        thumbnail: Some(vec![255; (4 * PREVIEW_SIDE * PREVIEW_SIDE) as usize].into()),
    };
    data.attachments.insert(id, vec![(&preview).into()]);
    app.feed.replace(data);
    let task = app.update(Msg::Viewer(viewer::Input::Open(viewer::Target::Sent(
        id, 0,
    ))));
    let mut stream = into_stream(task).ok_or_else(|| AppError::NotFound("viewer".into()))?;
    while let Some(action) = stream.next().await {
        if let Runtime::Output(msg) = action {
            let _ = app.update(msg.clone());
            assert!(matches!(
                app.viewer.as_ref().map(|v| &v.display),
                Some(viewer::Display::Preview(_))
            ));
            let _ = app.update(Msg::Viewer(viewer::Input::Close));
            let _ = app.update(msg);
            assert!(app.viewer.is_none());
            return Ok(());
        }
    }
    Err(AppError::NotFound("missing image result".into()))
}

#[tokio::test]
async fn graphite_shell_renders_markdown_activity_and_two_independent_editors() -> AppResult<()> {
    use limits::{Input, Source};
    use providers::{usage::Remaining, ReplyStage};
    let (e, mut s) = fixture().await?;
    s.split = None;
    e.rename_chat(CHAT, "Валідація даних").await?;
    e.rename_chat(PEER, "Рев’ю запиту").await?;
    for name in ["Схема таблиць", "Архітектура API", "Перевірка імпорту"]
    {
        e.create_chat(A, name).await?;
    }
    e.create_chat(C, "Нотатки до релізу").await?;
    e.change_chat(CHAT, ChatChange::Pin(true)).await?;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.change_chat(CHAT, ChatChange::Model(Some(ModelId("Gemini Pro".into()))))
        .await?;
    e.change_chat(PEER, ChatChange::Model(Some(ModelId("GPT-5".into()))))
        .await?;
    e.refresh_models(B).await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    for (source, left) in [
        (Source::Codex, 35.),
        (Source::Antigravity, 72.),
        (Source::Claude, 14.),
    ] {
        let key = app.limits.request_id(source)?;
        let mut report = e.agent_usage(A).await?;
        report.limits[1].left = Remaining::Percent(left);
        let _ = app.update(Msg::Limits(Input::Loaded(
            source,
            key,
            Ok(Arc::new(report)),
        )));
    }
    let question = "Як у Rust перевірити назву проєкту перед записом у базу?";
    let mut user = message(50, CHAT, question);
    user.role = MessageRole::User;
    app.feed.data.history.insert(CHAT, vec![Arc::new(user)]);
    for stage in [
        ReplyStage::Thinking,
        ReplyStage::Writing,
        ReplyStage::Saving,
    ] {
        app.feed.apply(Some(Event::RunProgress {
            chat_id: CHAT,
            run_id: RUN,
            stage,
        }));
    }
    let answer="## Перевірка назви проєкту\n\nВикористай `trim()`, щоб прибрати пробіли з обох боків. Перевіряти потрібно **очищену назву**.\n\n```rust\nfn project_name(raw: &str) -> Option<&str> {\n    let name = raw.trim();\n    (!name.is_empty()).then_some(name)\n}\n```\n\n### Що варто перевірити\n\n- Порожній рядок або самі пробіли повернуть `None`.\n- У назві *Карта міста* пробіл між словами збережеться.";
    let m = message(51, CHAT, answer);
    let mid = m.id;
    app.feed.apply(Some(Event::MessageCommitted {
        run_id: RUN,
        message: Arc::new(m),
    }));
    for _ in 0..60 {
        app.feed.tick();
    }
    let done = app
        .feed
        .completed
        .get_mut(&mid)
        .ok_or_else(|| AppError::NotFound("completion".into()))?;
    assert_eq!(done.stages.len(), 4);
    done.elapsed = std::time::Duration::from_millis(7200);
    let _ = app.update(Msg::Paste(
        CHAT,
        "Додай тести для цих випадків.\nПеревір також українські назви.".into(),
    ));
    capture(&app, 1320, 840, "chat")?;
    let _ = app.update(Msg::ToggleSteps(mid));
    assert!(app.feed.completed[&mid].expanded);
    let _ = app.update(Msg::ShowAgent(
        A,
        iced::Rectangle {
            x: 1278.,
            y: 7.,
            width: 30.,
            height: 30.,
        },
    ));
    capture(&app, 1320, 840, "agent")?;
    let _ = app.update(Msg::Close);
    let _ = app.update(Msg::ToggleSteps(mid));
    let mut peer = message(62, PEER, "На що звернути увагу під час рев’ю?");
    peer.role = MessageRole::User;
    app.feed.data.history.insert(PEER, vec![Arc::new(peer)]);
    app.feed.data.selection.split = Some(PEER);
    app.feed.editors.insert(PEER, Default::default());
    app.feed.apply(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: PEER,
        run_id: RUN,
        state: RunState::Streaming,
    }));
    app.feed.apply(Some(Event::MessageDelta{chat_id:PEER,run_id:RUN,text:"### Межі перевірки\n\n1. Додай перевірку на **порожній рядок**.\n2. Для Unicode рахуй символи, а не байти.\n\n```rust\nlet length = name.chars().count();".into()}));
    for _ in 0..60 {
        app.feed.tick();
    }
    assert_eq!(composer::prompt(&app.feed.editors[&PEER]), "");
    assert_eq!(app.feed.editors[&CHAT].line_count(), 2);
    capture(&app, 1320, 840, "split")?;
    capture(&app, 1060, 690, "compact")?;
    for (x, id) in [(661., A), (1033., B)] {
        let at = Point::new(x, 22.);
        let messages = gesture(&app, at, at);
        assert!(
            messages
                .iter()
                .any(|msg| matches!(msg,Msg::AgentOptions(owner,_) if *owner==id)),
            "Missing agent menu at {x}"
        );
    }
    let _ = app.update(Msg::ShowAgent(
        B,
        iced::Rectangle {
            x: 1278.,
            y: 7.,
            width: 30.,
            height: 30.,
        },
    ));
    capture(&app, 1320, 840, "menu")?;
    let _ = app.update(Msg::Close);
    app.feed.apply(Some(Event::PendingApprovalCreated {
        approval: approval(),
    }));
    let _ = app.update(Msg::Tab(Tab::Inbox));
    capture(&app, 1160, 720, "inbox")?;
    let _ = app.update(Msg::Tab(Tab::Graph));
    app.feed.apply(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: PEER,
        run_id: RUN,
        state: RunState::Completed,
    }));
    app.feed.data.graph.pending_approvals.clear();
    capture(&app, 1320, 840, "graph")?;
    Ok(())
}

#[tokio::test]
async fn code_copy_writes_only_the_clicked_block_to_the_clipboard_task() -> AppResult<()> {
    use iced::futures::StreamExt;
    use iced_runtime::{clipboard, task::into_stream, Action as Runtime};
    let (e, mut s) = fixture().await?;
    s.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let mut data = Data::load(&e, s).await?;
    data.history.insert(
        CHAT,
        vec![Arc::new(message(
            65,
            CHAT,
            "~~~rs\nlet x = 1;\n~~~\n\n~~~py\nprint('Привіт')\n~~~",
        ))],
    );
    app.feed.replace(data);
    let point = Point::new(988., 86.);
    let clicks = gesture(&app, point, point);
    let [Msg::CopyCode(code)] = clicks.as_slice() else {
        return Err(AppError::NotFound("Copy code".into()));
    };
    let mut writes = into_stream(app.update(Msg::CopyCode(Arc::clone(code))))
        .ok_or_else(|| AppError::NotFound("clipboard task".into()))?;
    assert!(
        matches!(writes.next().await, Some(Runtime::Clipboard(clipboard::Action::Write{contents,..})) if contents=="let x = 1;\n")
    );
    Ok(())
}

fn keystroke(key: iced::keyboard::Key, code: iced::keyboard::key::Code, ctrl: bool) -> iced::Event {
    use iced::keyboard::{self, Modifiers};
    iced::Event::Keyboard(keyboard::Event::KeyPressed {
        repeat: false,
        modified_key: key.clone(),
        key,
        physical_key: keyboard::key::Physical::Code(code),
        modifiers: if ctrl {
            Modifiers::COMMAND
        } else {
            Modifiers::empty()
        },
        location: keyboard::Location::Standard,
        text: None,
    })
}

#[test]
fn physical_shortcuts_are_layout_independent_and_palette_owns_navigation() {
    use iced::keyboard::{key::Code, Key};
    let ctrl =
        |code, open| composer::shortcut(keystroke(Key::Character("л".into()), code, true), open);
    assert!(matches!(
        ctrl(Code::KeyK, false),
        Some(Msg::Palette(palette::Input::Toggle))
    ));
    assert!(matches!(
        ctrl(Code::KeyK, true),
        Some(Msg::Palette(palette::Input::Toggle))
    ));
    assert!(matches!(ctrl(Code::KeyF, false), Some(Msg::FindChats)));
    assert!(matches!(
        ctrl(Code::KeyN, false),
        Some(Msg::Command(palette::Command::NewChat))
    ));
    assert!(matches!(
        ctrl(Code::Backslash, false),
        Some(Msg::Command(palette::Command::Split))
    ));
    for (code, tab) in [
        (Code::Digit1, Tab::Chats),
        (Code::Digit2, Tab::Inbox),
        (Code::Digit3, Tab::Graph),
        (Code::Digit4, Tab::Logs),
        (Code::Comma, Tab::Settings),
    ] {
        assert!(matches!(ctrl(code,false),Some(Msg::Tab(t)) if tab == t));
        assert!(ctrl(code, true).is_none());
    }
}

#[tokio::test]
async fn command_palette_search_keys_and_modal_dismissal() -> AppResult<()> {
    use iced::keyboard::{
        key::{Code, Named},
        Key,
    };
    use palette::{Command, Input};
    let (engine, mut s) = fixture().await?;
    s.split = None;
    engine
        .change_chat(PEER, ChatChange::Model(Some(ModelId("GPT-5".into()))))
        .await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&engine, s).await?))));
    let key = |named, code| {
        composer::shortcut(keystroke(Key::Named(named), code, false), true)
            .ok_or_else(|| AppError::NotFound("palette shortcut".into()))
    };
    let _ = app.update(Msg::Palette(Input::Toggle));
    capture(&app, 1320, 840, "palette")?;
    let _ = app.update(key(Named::ArrowUp, Code::ArrowUp)?);
    assert!(app
        .palette
        .as_ref()
        .is_some_and(|p| p.selected + 1 == p.items.len() && p.start() > 0));
    let _ = app.update(key(Named::ArrowDown, Code::ArrowDown)?);
    assert!(app.palette.as_ref().is_some_and(|p| p.selected == 0));
    for (query, command) in [
        ("refresh", Command::Refresh),
        ("open settings", Command::Open(Tab::Settings)),
        ("launch", Command::Chat(CHAT)),
        ("Reviewer", Command::Agent(B)),
        ("Editor", Command::Agent(C)),
        ("gpt-5", Command::Chat(PEER)),
        ("ChatGPT", Command::Chat(PEER)),
        ("notes review", Command::Chat(PEER)),
    ] {
        let _ = app.update(Msg::Palette(Input::Search(query.into())));
        assert!(app
            .palette
            .as_ref()
            .is_some_and(|p| p.items.iter().any(|item| item.command == command)));
    }
    let _ = app.update(Msg::Palette(Input::Search("Publishing".into())));
    assert!(app.palette.as_ref().is_some_and(|p| p
        .items
        .iter()
        .any(|i| matches!(i.command, Command::Project(_)))));
    let _ = app.update(Msg::Palette(Input::Search("no such title".into())));
    let _ = app.update(key(Named::Enter, Code::Enter)?);
    render(&app, 1060, 690)?;
    let _ = app.update(key(Named::Escape, Code::Escape)?);
    assert!(app.palette.is_none());
    let _ = app.update(Msg::Palette(Input::Toggle));
    let outside = Point::new(20., 95.);
    assert!(matches!(
        gesture(&app, outside, outside).as_slice(),
        [Msg::Palette(Input::Close)]
    ));
    let _ = app.update(Msg::Palette(Input::Search("Re".into())));
    capture(&app, 1320, 840, "search")?;
    let _ = app.update(Msg::Palette(Input::Search("Reviewer GPT-5".into())));
    let _ = app.update(key(Named::Enter, Code::Enter)?);
    assert!(app.palette.is_none());
    assert_eq!(app.selection.chat, Some(PEER));
    assert_eq!(app.selection.agent, Some(B));
    Ok(())
}

#[tokio::test]
async fn unread_is_per_chat_and_only_visible_panes_are_read() -> AppResult<()> {
    let (engine, mut s) = fixture().await?;
    s.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&engine, s).await?))));
    let finish = |chat_id| {
        Msg::Event(Some(Event::RunStateChanged {
            run_id: RUN,
            agent_id: if chat_id == CHAT { A } else { B },
            chat_id,
            state: RunState::Completed,
        }))
    };
    let _ = app.update(finish(CHAT));
    assert!(app.mission.unread.is_empty());
    let _ = app.update(finish(PEER));
    let _ = app.update(finish(PEER));
    assert_eq!(app.mission.unread.len(), 1);
    let _ = app.update(Msg::Command(palette::Command::Split));
    assert_eq!(app.selection.split, Some(PEER));
    let _ = app.update(finish(PEER));
    assert!(app.mission.unread.is_empty());
    let _ = app.update(Msg::Tab(Tab::Graph));
    let _ = app.update(Msg::Event(Some(Event::MessageCommitted {
        run_id: RUN,
        message: Arc::new(message(101, CHAT, "Ready")),
    })));
    assert!(app.mission.unread.contains_key(&CHAT));
    let _ = app.update(Msg::ChooseChat(CHAT));
    assert!(app.mission.unread.is_empty());
    let _ = app.update(Msg::Tab(Tab::Inbox));
    let _ = app.update(finish(CHAT));
    assert!(app.mission.unread.is_empty());
    let _ = app.update(finish(PEER));
    assert!(app.mission.unread.contains_key(&PEER));
    let _ = app.update(Msg::ChooseChat(PEER));
    assert!(app.mission.unread.is_empty());
    Ok(())
}

#[tokio::test]
async fn mission_filters_badge_and_offscreen_approval_preview() -> AppResult<()> {
    use mission::Filter::*;
    let (engine, mut s) = fixture().await?;
    let other = engine.create_chat(C, "Editorial calendar").await?;
    let failed = engine.create_chat(A, "Audience research").await?;
    let project = engine.create_chat(B, "Pricing analysis").await?;
    engine.update_agent_position(B, 380., 210.).await?;
    let mut edge = engine
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .edges
        .into_iter()
        .find(|e| e.source_agent_id == A)
        .ok_or_else(|| AppError::NotFound("edge".into()))?;
    edge.mode = EdgeMode::RequireApproval;
    let edge = engine.update_edge(edge).await?;
    let text = "Start with a small customer cohort. Track weekly retention and time to first value. After two weeks, invite participants to share feedback on the pilot. Збери пропозиції команди." ;
    engine.send_user_message(CHAT, text).await?;
    engine.wait_idle().await;
    s.split = None;
    s.chat = Some(PEER);
    s.agent = Some(B);
    let data = Data::load(&engine, s).await?;
    assert!(!data.history.contains_key(&CHAT));
    let excerpt = data
        .graph
        .approval_previews
        .values()
        .next()
        .ok_or_else(|| AppError::NotFound("preview".into()))?;
    assert_eq!(excerpt.chars().count(), 160);
    assert!(excerpt.ends_with('…'));
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine);
    let _ = app.update(Msg::Loaded(Ok(Arc::new(data))));
    let _ = app.update(Msg::Tab(Tab::Inbox));
    let _ = app.update(Msg::Event(Some(Event::RunStateChanged {
        agent_id: A,
        chat_id: failed.id,
        run_id: RunId(Uuid::from_u128(8)),
        state: RunState::Failed {
            message: "The connection timed out. Try again.".into(),
        },
    })));
    let _ = app.update(Msg::CloseNotice);
    let _ = app.update(Msg::Event(Some(Event::MessageCommitted {
        run_id: RunId(Uuid::from_u128(9)),
        message: Arc::new(message(
            68,
            other.id,
            "The first draft is ready. It includes three launch posts and two follow-up emails.",
        )),
    })));
    let _ = app.update(Msg::Event(Some(Event::RunStateChanged {
        agent_id: B,
        chat_id: project.id,
        run_id: RUN,
        state: RunState::Streaming,
    })));
    let _ = app.update(Msg::Event(Some(Event::RunProgress {
        run_id: RUN,
        chat_id: project.id,
        stage: providers::ReplyStage::Searching,
    })));
    for (filter, count) in [(Approvals, 1), (Running, 1), (Unread, 2), (All, 4)] {
        let _ = app.update(Msg::Filter(filter));
        assert_eq!(
            app.mission.count(&app.feed.data.graph, app.mission.filter),
            count
        );
        for kind in [Approvals, Running, Unread] {
            assert_eq!(
                app.mission.filter.includes(kind),
                filter == All || filter == kind
            );
        }
        render(&app, 1060, 690)?;
    }
    capture(&app, 1320, 840, "mission")?;
    let click = |x, y| {
        let at = Point::new(x, y);
        gesture(&app, at, at)
    };
    assert!(matches!(
        click(200., 285.).as_slice(),
        [Msg::Run(Action::Approve(..))]
    ));
    assert!(matches!(
        click(270., 285.).as_slice(),
        [Msg::Run(Action::Reject(..))]
    ));
    assert!(matches!(
        click(880., 285.).as_slice(),
        [Msg::ChooseChat(CHAT)]
    ));
    assert!(
        matches!(click(912.,360.).as_slice(),[Msg::Run(Action::Cancel(id))] if *id == project.id)
    );
    assert!(matches!(click(410.,475.).as_slice(),[Msg::ChooseChat(id)] if *id==other.id));
    let _ = app.update(Msg::Tab(Tab::Graph));
    let _ = app.update(Msg::GraphPanel(mission::Panel::Activity));
    capture(&app, 1320, 840, "graph-activity")?;
    let _ = app.update(Msg::EditEdge(Some(edge.id)));
    capture(&app, 1320, 840, "selected")?;
    let _ = app.update(Msg::Tab(Tab::Chats));
    capture(&app, 1320, 840, "unread")?;
    let _ = app.update(Msg::ToggleInspector(PEER));
    capture(&app, 1320, 840, "chain")?;
    // Click the incoming lineage card, even if a summary above it changes height.
    // The sidebar also lists this chat, so match only within the inspector.
    let mut renderer = iced::Renderer::new(iced::Font::DEFAULT, 16.into());
    let size = Size::new(1060., 690.);
    let mut ui = UserInterface::build(app.view(), size, Default::default(), &mut renderer);
    ui.draw(
        &mut renderer,
        &view::theme(app.settings.values.theme_preset),
        &Default::default(),
        iced::mouse::Cursor::Unavailable,
    );
    let origin = screens::paragraph_in_region(&mut renderer, "Launch brief", size.width - 290.)?;
    let at = Point::new(origin.x + 4., origin.y + 4.);
    assert!(matches!(
        gesture(&app, at, at).as_slice(),
        [Msg::ChooseChat(CHAT)]
    ));
    Ok(())
}

#[tokio::test]
async fn mentions_resolve_names_providers_and_transfer_to_split() -> AppResult<()> {
    let (engine, mut s) = fixture().await?;
    s.split = None;
    engine
        .send_user_message(CHAT, "Summarize the interview notes.")
        .await?;
    engine.wait_idle().await;
    let mut data = Data::load(&engine, s).await?;
    assert_eq!(composer::mention(&data, A, "hello @Reviewer")?, None);
    assert_eq!(
        composer::mention(&data, A, "@chatGPT Перевір 🌍")?,
        Some((B, "Перевір 🌍"))
    );
    assert!(composer::mention(&data, A, "@ReviewerExtra text").is_err());
    assert!(composer::mention(&data, A, "@Researcher self").is_err());
    assert!(composer::destination(&data, CHAT, "@Claude ").is_err());
    for node in &mut data.graph.nodes {
        if node.agent.id == C {
            node.agent.name = "Редактор тексту".into();
        }
    }
    assert_eq!(
        composer::mention(&data, A, "@Редактор тексту Зроби коротше")?,
        Some((C, "Зроби коротше"))
    );
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(data))));
    let _ = app.update(Msg::Paste(CHAT, "@".into()));
    capture(&app, 1320, 840, "mentions")?;
    let _ = app.update(Msg::Mention(CHAT, "Reviewer".into()));
    let _ = app.update(Msg::Paste(CHAT, "Check the conclusions.".into()));
    assert_eq!(
        composer::prompt(&app.feed.editors[&CHAT]),
        "@Reviewer Check the conclusions."
    );
    // The target composer is still off screen when the handoff starts.
    engine.save_draft(PEER, "Private notes", None).await?;
    save_pending(&mut app).await?;
    assert!(engine.load_draft(CHAT).await?.text.starts_with("@Reviewer"));
    let task = app.update(Msg::Send(CHAT));
    let sent = result_of(task).await?;
    let _ = app.update(sent);
    assert_eq!(app.selection.split, Some(PEER));
    assert!(composer::prompt(&app.feed.editors[&CHAT]).is_empty());
    engine.wait_idle().await;
    assert!(engine.load_draft(CHAT).await?.text.is_empty());
    assert_eq!(engine.load_draft(PEER).await?.text, "Private notes");
    let delivered = engine.list_messages(PEER).await?;
    assert!(delivered[2].content.contains("interview notes"));
    assert!(delivered[2].content.ends_with("Check the conclusions."));
    assert!(matches!(
        delivered[2].origin,
        MessageOrigin::Forwarded { .. }
    ));
    Ok(())
}

#[tokio::test]
async fn inspector_artifacts_lineage_and_same_agent_fork() -> AppResult<()> {
    use view::InspectorTab::*;
    let (e, mut s) = fixture().await?;
    s.split = None;
    let text="Two changes for the pilot.\n\n```rust src/main.rs\nfn main() {\n    println!(\"Привіт 🌍\");\n}\n```\n\n~~~sql\nSELECT 1;\n~~~";
    let doc="Pilot notes\n\nCheck the database before collecting feedback.\n\n1. Start with a small customer cohort.\n2. Track weekly retention and time to first value.\n3. Request feedback at the end of week two.";
    e.send_with_attachments(
        CHAT,
        text,
        vec![Attachment {
            preview: AttachmentPreview {
                name: "Pilot notes.md".into(),
                size: doc.len() as u32,
                thumbnail: None,
            },
            body: AttachmentBody::Text(Arc::from(doc)),
        }],
    )
    .await?;
    e.wait_idle().await;
    let mut data = Data::load(&e, s).await?;
    let cut = data.history[&CHAT][3].id;
    let code = &data.code[&cut];
    assert_eq!(code.len(), 2);
    assert_eq!(code[0].0, "rust src/main.rs");
    assert!(code[0].1.contains("Привіт 🌍"));
    assert_eq!(&*code[1].1, "SELECT 1;\n");
    // Use a distinct sample prompt under the echo reply for the inspector preview.
    let rows = data
        .history
        .get_mut(&CHAT)
        .ok_or_else(|| AppError::NotFound("chat".into()))?;
    let prompt = Arc::make_mut(&mut rows[2]);
    prompt.content = "Show me a Rust starter and a database check for this pilot.".into();
    data.code.remove(&prompt.id);
    let source = prompt.id;
    Arc::make_mut(&mut rows[3]).content = text.into();
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(data))));
    let _ = app.update(Msg::ToggleInspector(CHAT));
    capture(&app, 1320, 840, "lineage")?;
    let _ = app.update(Msg::Inspect(CHAT, Artifacts));
    capture(&app, 1320, 840, "artifacts")?;
    use artifact::{Content, Input, Source};
    let at = Point::new(887., 175.);
    let clicks = gesture(&app, at, at);
    let [Msg::Artifact(Input::Open(code))] = clicks.as_slice() else {
        return Err(AppError::NotFound("code preview".into()));
    };
    assert_eq!(code.filename(), "main.rs");
    let _ = app.update(Msg::Artifact(Input::Open(code.clone())));
    assert!(
        matches!(app.artifact.as_ref().map(|p|&p.content),Some(Content::Text(code)) if code.contains("Привіт 🌍"))
    );
    capture(&app, 1320, 840, "preview-code")?;
    let _ = app.update(Msg::Close);
    let at = Point::new(887., 397.);
    let clicks = gesture(&app, at, at);
    assert!(
        matches!(clicks.as_slice(),[Msg::Artifact(Input::Open(Source::File{message,..}))] if *message==source)
    );
    let file = Source::File {
        message: source,
        ordinal: 0,
        name: "Pilot notes.md".into(),
    };
    let loading = app.update(Msg::Artifact(Input::Open(file.clone())));
    let _ = app.update(result_of(loading).await?);
    capture(&app, 1320, 840, "preview-document")?;
    let at = Point::new(770., 588.);
    assert!(
        matches!(gesture(&app,at,at).as_slice(),[Msg::CopyCode(value)] if value.contains("database before"))
    );
    let at = Point::new(885., 588.);
    assert!(
        matches!(gesture(&app,at,at).as_slice(),[Msg::Artifact(Input::Save(Source::File{message,..}))] if *message==source)
    );
    let _ = app.update(Msg::Close);
    let loading = app.update(Msg::Artifact(Input::Open(file)));
    let _ = app.update(Msg::Close);
    let _ = app.update(result_of(loading).await?);
    assert!(app.artifact.is_none());
    let missing = Source::File {
        message: source,
        ordinal: 1,
        name: "Legacy.docx".into(),
    };
    let loading = app.update(Msg::Artifact(Input::Open(missing.clone())));
    let _ = app.update(result_of(loading).await?);
    assert!(matches!(
        app.artifact.as_ref().map(|p| &p.content),
        Some(Content::Unavailable(_))
    ));
    assert!(missing.bytes(&e).await.is_err());
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::Close);
    let copied = result_of(app.update(Msg::Artifact(Input::CopyFile(source, 0)))).await?;
    assert!(matches!(copied,Msg::CopyCode(value) if &*value==doc));
    let task = app.update(Msg::Run(Action::Fork(CHAT, cut, actions::ForkMode::Split)));
    let reload = app.update(result_of(task).await?);
    let _ = app.update(result_of(reload).await?);
    let branch = app
        .selection
        .split
        .ok_or_else(|| AppError::NotFound("split fork".into()))?;
    assert_ne!(branch, CHAT);
    assert_eq!(app.feed.data.history[&branch].len(), 4);
    assert_eq!(app.feed.data.chat(branch).map(|c| c.agent_id), Some(A));
    let _ = app.update(Msg::Inspect(branch, Lineage));
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::ToggleInspector(branch));
    capture(&app, 1320, 840, "fork")?;
    let task = app.update(Msg::Run(Action::Fork(
        CHAT,
        MessageId(Uuid::from_u128(10)),
        actions::ForkMode::Open,
    )));
    let reload = app.update(result_of(task).await?);
    let _ = app.update(result_of(reload).await?);
    assert!(app.selection.split.is_none());
    let opened = app
        .selection
        .chat
        .ok_or_else(|| AppError::NotFound("opened fork".into()))?;
    assert_ne!(opened, CHAT);
    assert_eq!(app.feed.data.history[&opened].len(), 2);
    Ok(())
}

#[tokio::test]
async fn documents_and_code_reopen_and_export_without_original_paths() -> AppResult<()> {
    use std::io::Write;
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("agent_mesh.db");
    let url = format!("sqlite://{}", db_path.display());
    let repository = Arc::new(SqliteRepository::connect_and_migrate(&url).await?);
    let e = MeshOrchestrator::new(repository.clone(), Arc::new(Factory));
    let ws = e.create_workspace("Local").await?;
    e.create_agent(&agent(B, ws.id, "Writer", 0.)).await?;
    let chat = e.create_chat(B, "Export test").await?.id;
    let original = tempfile::tempdir()?;
    let word = original.path().join("План.docx");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&word)?);
    zip.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .map_err(|_| AppError::Attachment("DOCX"))?;
    zip.write_all(
        "<w:document><w:p><w:t>Привіт 🌍 &amp; DOCX</w:t></w:p></w:document>".as_bytes(),
    )?;
    drop(zip.finish().map_err(|_| AppError::Attachment("DOCX"))?);
    let note = original.path().join("notes.md");
    std::fs::write(&note, "First\r\nРядок\r\n")?;
    let bmp = original.path().join("picture.bmp");
    image::RgbImage::new(12, 12)
        .save(&bmp)
        .map_err(|_| AppError::Attachment("BMP"))?;
    let originals = [
        std::fs::read(&word)?,
        std::fs::read(&note)?,
        std::fs::read(&bmp)?,
    ];
    let files = vec![
        attachments::load(&word)?,
        attachments::load(&note)?,
        attachments::load(&bmp)?,
    ];
    let code = "fn sample() { }\n";
    e.send_with_attachments(chat, &format!("```rust src/lib.rs\n{code}```"), files)
        .await?;
    e.wait_idle().await;
    let message = e.list_messages(chat).await?[0].id;
    drop(e);
    repository.pool().close().await;
    drop(repository);
    drop(original);
    let e = data::connect(dir.path()).await?;
    let data = Data::load(&e, Selection::default()).await?;
    assert_eq!(data.attachments[&message].len(), 3);
    assert_eq!(
        e.attachment_text(message, 0).await?.as_deref(),
        Some("Привіт 🌍 & DOCX\n")
    );
    assert_eq!(
        e.attachment_text(message, 1).await?.as_deref(),
        Some("First\r\nРядок\r\n")
    );
    assert!(e
        .attachment_image(message, 2)
        .await?
        .is_some_and(|bytes| bytes.starts_with(b"\x89PNG")));
    let (label, body) = &data.code[&message][0];
    let snippet = artifact::Source::Code {
        label: label.clone(),
        body: body.clone(),
    };
    let out = dir.path().join(snippet.filename());
    artifact::write_file(&out, &snippet.bytes(&e).await?)?;
    assert_eq!(std::fs::read_to_string(out)?, code);
    let fork = e.fork_chat(chat, message).await?;
    e.delete_chat(chat).await?;
    assert!(e.attachment_bytes(message, 0).await?.is_none());
    let copy = e.list_messages(fork.id).await?[0].id;
    for (i, original) in originals.iter().enumerate() {
        let source = artifact::Source::File {
            message: copy,
            ordinal: i as u32,
            name: data.attachments[&message][i].name.clone(),
        };
        let path = dir.path().join(source.filename());
        artifact::write_file(&path, &source.bytes(&e).await?)?;
        assert_eq!(&std::fs::read(path)?, original);
    }
    assert_eq!(
        e.attachment_text(copy, 0).await?.as_deref(),
        Some("Привіт 🌍 & DOCX\n")
    );
    Ok(())
}

#[tokio::test]
async fn live_drafts_update_an_open_editor_and_protect_concurrent_typing() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let mut events = e.subscribe();
    let file = attachment_codec::attachment("phone.md".into(), b"test".to_vec())?;
    e.save_draft(CHAT, "phone", Some(&[file])).await?;
    let load = app.update(Msg::Event(events.recv().await.ok()));
    let _ = app.update(result_of(load).await?);
    assert_eq!(composer::prompt(&app.feed.editors[&CHAT]), "phone");
    assert_eq!(app.attachments.drafts[&CHAT].files.len(), 1);
    let _ = app.update(Msg::Paste(CHAT, " local".into()));
    e.save_draft(CHAT, "other", Some(&[])).await?;
    let load = app.update(Msg::Event(events.recv().await.ok()));
    let _ = app.update(result_of(load).await?);
    assert!(app.autosave.conflicts.contains_key(&CHAT));
    assert_eq!(composer::prompt(&app.feed.editors[&CHAT]), "phone local");
    let save = app.update(Msg::KeepLocal(CHAT));
    let _ = app.update(result_of(save).await?);
    assert_eq!(e.load_draft(CHAT).await?.text, "phone local");
    assert_eq!(e.load_draft(CHAT).await?.files.len(), 1);
    let _ = app.update(Msg::Paste(CHAT, " unsaved".into()));
    e.discard_drafts(&[CHAT]).await?;
    let save = app.update(Msg::SaveDrafts);
    let load = app.update(result_of(save).await?);
    let _ = app.update(result_of(load).await?);
    assert!(app.autosave.conflicts.contains_key(&CHAT));
    let load = app.update(Msg::UseShared(CHAT));
    let _ = app.update(result_of(load).await?);
    assert!(composer::prompt(&app.feed.editors[&CHAT]).is_empty());
    assert!(app.draft_preview(CHAT).is_none());
    assert!(!app.attachments.drafts.contains_key(&CHAT));
    Ok(())
}

async fn save_pending(app: &mut App) -> AppResult<()> {
    let msg = result_of(app.update(Msg::SaveDrafts)).await?;
    assert!(matches!(&msg, Msg::DraftsSaved(errors) if errors.is_empty()));
    let _ = app.update(msg);
    Ok(())
}

#[tokio::test]
async fn split_drafts_reopen_from_disk_without_the_original_files() -> AppResult<()> {
    use attachments::{Input, Source};
    let dir = tempfile::tempdir()?;
    let url = format!("sqlite://{}", dir.path().join("agent_mesh.db").display());
    let repo = Arc::new(SqliteRepository::connect_and_migrate(&url).await?);
    let e = MeshOrchestrator::new(repo.clone(), Arc::new(Factory));
    let ws = e.create_workspace("Studio").await?.id;
    e.create_agent(&agent(A, ws, "Writer", 0.)).await?;
    e.create_agent(&agent(B, ws, "Reviewer", 320.)).await?;
    e.create_edge(A, B, EdgeMode::Manual, None).await?;
    let left = e.create_chat(A, "Release notes").await?.id;
    let right = e.create_chat(B, "Design review").await?.id;
    let selection = Selection {
        project: Some(ws),
        agent: Some(A),
        chat: Some(left),
        split: Some(right),
    };
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, selection).await?))));
    let originals = tempfile::tempdir()?;
    let note = originals.path().join("Зміни.md");
    std::fs::write(&note, "Текст нотатки\n")?;
    let picture = originals.path().join("palette.bmp");
    image::RgbImage::from_fn(96, 72, |x, y| image::Rgb([100, x as u8 * 2, y as u8 * 3]))
        .save(&picture)
        .map_err(|_| AppError::Attachment("BMP"))?;
    let bytes = std::fs::read(&picture)?;
    let first = "Підготуй опис оновлення.\n";
    let second = "Перевір контраст кольорів.";
    let _ = app.update(Msg::Paste(left, first.into()));
    for (id, path) in [(left, note), (right, picture)] {
        let task = app.update(Msg::Attach(Input::Begin(Some(id), Source::Drop(path))));
        let _ = app.update(result_of(task).await?);
    }
    drop(originals);
    // Edit while the first save is in flight, then close before the next timer.
    let save = app.update(Msg::SaveDrafts);
    let extra = "Згадай чернетки ✨\n";
    let _ = app.update(Msg::Paste(left, extra.into()));
    let _ = app.update(Msg::Paste(right, second.into()));
    let _ = app.update(Msg::CloseRequested(iced::window::Id::unique()));
    let flush = app.update(result_of(save).await?);
    let saved = result_of(flush).await?;
    assert!(matches!(&saved, Msg::DraftsSaved(errors) if errors.is_empty()));
    let _ = app.update(saved);
    drop(app);
    drop(e);
    repo.pool().close().await;
    drop(repo);

    let repo = Arc::new(SqliteRepository::connect_and_migrate(&url).await?);
    let e = MeshOrchestrator::new(repo, Arc::new(Factory));
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.engine = Some(e.clone());
    app.selection = selection;
    let load = app.reload();
    let _ = app.update(result_of(load).await?);
    assert_eq!(
        composer::prompt(&app.feed.editors[&left]),
        format!("{first}{extra}")
    );
    assert_eq!(composer::prompt(&app.feed.editors[&right]), second);
    assert_eq!(
        app.attachments.drafts[&left].files[0].body.text(),
        Some("Текст нотатки\n")
    );
    let restored = &app.attachments.drafts[&right];
    assert!(restored.cards[0].image.is_some());
    assert_eq!(restored.files[0].body.original(), Some(bytes.as_slice()));
    assert!(app.feed.data.history.values().all(Vec::is_empty));
    assert_eq!(app.draft_preview(left).as_deref(), Some(first.trim()));
    assert_eq!(app.draft_preview(right).as_deref(), Some(second));
    capture(&app, 1320, 840, "drafts")?;

    let refresh = app.reload();
    let _ = app.update(Msg::Paste(left, "Нова правка".into()));
    let _ = app.update(result_of(refresh).await?);
    assert!(composer::prompt(&app.feed.editors[&left]).ends_with("Нова правка"));
    let sent = result_of(app.update(Msg::Send(right))).await?;
    assert!(matches!(sent, Msg::Done(Ok(Effect::Sent(..)), ..)));
    let _ = app.update(sent);
    e.wait_idle().await;
    assert!(app.draft_preview(right).is_none());
    let sent_draft = e.load_draft(right).await?;
    assert!(sent_draft.files.is_empty() && sent_draft.text.is_empty());
    let message = e.list_messages(right).await?[0].id;
    assert_eq!(e.attachment_bytes(message, 0).await?, Some(bytes));
    assert_eq!(e.load_draft(left).await?.files.len(), 1);
    let _ = app.update(Msg::Attach(Input::Remove(left, 0)));
    save_pending(&mut app).await?;
    let remaining = e.load_draft(left).await?;
    assert!(remaining.files.is_empty());
    assert!(remaining.text.ends_with("Нова правка"));
    Ok(())
}

#[tokio::test]
async fn draft_send_overtakes_save_and_keeps_the_next_edit() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(Msg::Paste(CHAT, "Ready".into()));
    let save = app.update(Msg::SaveDrafts);
    let send = app.update(Msg::Send(CHAT));
    let _ = app.update(Msg::Paste(CHAT, " again".into()));
    let _ = app.update(result_of(send).await?);
    let _ = app.update(result_of(save).await?);
    e.wait_idle().await;
    assert!(e.load_draft(CHAT).await?.text.is_empty());
    save_pending(&mut app).await?;
    assert_eq!(e.load_draft(CHAT).await?.text, "Ready again");
    use iced::widget::text_editor::{Action, Edit};
    let _ = app.update(Msg::Edit(CHAT, Action::SelectAll));
    let _ = app.update(Msg::Edit(CHAT, Action::Edit(Edit::Backspace)));
    save_pending(&mut app).await?;
    assert!(e.load_draft(CHAT).await?.text.is_empty());
    Ok(())
}

#[tokio::test]
async fn draft_files_survive_rejected_send_and_cascade_on_delete() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let dir = tempfile::tempdir()?;
    let png = dir.path().join("photo.png");
    image::RgbImage::new(8, 8)
        .save(&png)
        .map_err(|_| AppError::Attachment("PNG"))?;
    let task = app.update(Msg::Attach(attachments::Input::Begin(
        Some(CHAT),
        attachments::Source::Drop(png),
    )));
    let _ = app.update(result_of(task).await?);
    save_pending(&mut app).await?;
    let rejected = result_of(app.update(Msg::Send(CHAT))).await?;
    assert!(matches!(rejected, Msg::Done(Err(_), ..)));
    let _ = app.update(rejected);
    assert_eq!(e.load_draft(CHAT).await?.files.len(), 1);
    assert_eq!(app.attachments.drafts[&CHAT].files.len(), 1);
    let branch = e.fork_chat(CHAT, MessageId(Uuid::from_u128(10))).await?;
    assert!(e.load_draft(branch.id).await?.files.is_empty());
    e.delete_chat(CHAT).await?;
    e.save_draft(CHAT, "late", None).await?;
    let deleted = e.load_draft(CHAT).await?;
    assert!(deleted.files.is_empty() && deleted.text.is_empty());
    Ok(())
}

#[tokio::test]
async fn sidebar_drafts_include_unopened_chats_and_prefer_live_edits() -> AppResult<()> {
    use iced::widget::text_editor::{Action, Edit};
    let (e, mut selection) = fixture().await?;
    selection.split = None;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.save_draft(PEER, "\n   Перевір   висновки\nДругий рядок", None)
        .await?;
    e.save_draft(CHAT, "Попередня версія", None).await?;
    let file_chat = e.create_chat(A, "Матеріали").await?.id;
    let file = Attachment {
        preview: AttachmentPreview {
            name: "План.md".into(),
            size: 4,
            thumbnail: None,
        },
        body: AttachmentBody::Text("body".into()),
    };
    e.save_draft(file_chat, " \n ", Some(&[file])).await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let data = Data::load(&e, selection).await?;
    assert_eq!(data.restored.len(), 1);
    let _ = app.update(Msg::Loaded(Ok(Arc::new(data))));
    assert!(!app.feed.editors.contains_key(&PEER));
    assert!(!app.attachments.drafts.contains_key(&file_chat));
    assert_eq!(app.draft_preview(PEER).as_deref(), Some("Перевір висновки"));
    assert_eq!(app.draft_preview(file_chat).as_deref(), Some("План.md"));
    assert_eq!(app.draft_preview(CHAT).as_deref(), Some("Попередня версія"));
    let _ = app.update(Msg::Edit(CHAT, Action::SelectAll));
    let _ = app.update(Msg::Edit(CHAT, Action::Edit(Edit::Backspace)));
    assert!(app.draft_preview(CHAT).is_none());
    let _ = app.update(Msg::Paste(CHAT, "  \n ".into()));
    assert!(app.draft_preview(CHAT).is_none());
    let _ = app.update(Msg::Paste(
        CHAT,
        "Додай  приклади для кожного етапу.\nЩе один рядок.".into(),
    ));
    assert_eq!(
        app.draft_preview(CHAT).as_deref(),
        Some("Додай приклади для кожного етапу.")
    );
    capture(&app, 1320, 840, "sidebar-drafts")?;
    let preview = sidebar_point(157., 161.);
    assert!(matches!(
        gesture(&app, preview, preview).as_slice(),
        [Msg::ChooseChat(PEER)]
    ));
    let _ = app.update(Msg::SearchChats(Some("Review".into())));
    render(&app, 1060, 690)?;
    Ok(())
}

#[test]
fn sidebar_preview_preserves_combined_emoji_and_trims_before_ellipsis() {
    assert_eq!(drafts::shorten("👩‍💻 Порада", 1), "👩‍💻…");
    assert_eq!(drafts::shorten("План зустрічі", 5), "План…");
}

#[tokio::test]
async fn filter_and_discard_an_unopened_draft_preserves_chat_and_selection() -> AppResult<()> {
    let (e, mut s) = fixture().await?;
    s.split = None;
    let foreign = e.create_chat(C, "Матеріали для статті").await?.id;
    let file = Attachment {
        preview: AttachmentPreview {
            name: "План.md".into(),
            size: 4,
            thumbnail: None,
        },
        body: AttachmentBody::Text("body".into()),
    };
    e.save_draft(foreign, "", Some(&[file])).await?;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.save_draft(PEER, "Перевір висновки та запропонуй правки", None)
        .await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    assert_eq!(app.sidebar_drafts().len(), 2);
    let filter = Point::new(240., 104.);
    let click = gesture(&app, filter, filter);
    assert!(matches!(
        click.as_slice(),
        [Msg::ChatFilter(ChatFilter::Drafts)]
    ));
    let _ = app.update(click[0].clone());
    capture(&app, 1320, 840, "draft-filter")?;
    let peer = Point::new(140., 239.);
    assert!(matches!(
        gesture(&app, peer, peer).as_slice(),
        [Msg::ChooseChat(PEER)]
    ));
    let third = Point::new(140., 293.);
    assert!(gesture(&app, third, third).is_empty());
    let _ = app.update(Msg::SearchChats(Some("висновки".into())));
    let result = Point::new(145., 256.);
    assert!(matches!(
        gesture(&app, result, result).as_slice(),
        [Msg::ChooseChat(PEER)]
    ));
    let _ = app.update(Msg::SearchChats(None));
    assert!(app.nav.filter == ChatFilter::Drafts);
    open_chat_menu(&mut app, Point::new(288., 239.), PEER).await?;
    capture(&app, 1320, 840, "discard-menu")?;
    let discard = Point::new(350., 475.);
    let click = gesture(&app, discard, discard);
    assert!(matches!(
        click.as_slice(),
        [Msg::Open(Dialog::DiscardDraft(PEER))]
    ));
    let _ = app.update(click[0].clone());
    capture(&app, 1060, 690, "discard-confirm")?;
    let _ = app.update(Msg::Close);
    assert!(app.draft_preview(PEER).is_some());
    let _ = app.update(click[0].clone());
    let done = result_of(app.update(Msg::Save)).await?;
    assert!(matches!(
        done,
        Msg::Done(Ok(Effect::DraftsDiscarded), true, ref ids) if ids.as_ref() == [PEER]
    ));
    let reload = app.update(done);
    assert!(app.draft_preview(PEER).is_none());
    let _ = app.update(result_of(reload).await?);
    assert_eq!(app.selection.chat, Some(CHAT));
    assert!(!app.feed.editors.contains_key(&PEER));
    assert_eq!(app.sidebar_drafts().len(), 1);
    assert_eq!(app.draft_preview(foreign).as_deref(), Some("План.md"));
    assert_eq!(e.list_messages(PEER).await?.len(), 2);
    assert!(app.feed.data.prefs[&PEER].pinned);
    assert!(e.load_draft(PEER).await?.text.is_empty());
    let _ = app.update(Msg::Open(Dialog::DiscardDraft(foreign)));
    let done = result_of(app.update(Msg::Save)).await?;
    let _ = app.update(done);
    assert!(e.load_draft(foreign).await?.files.is_empty());
    assert!(app.sidebar_drafts().is_empty());
    assert_eq!(app.selection.chat, Some(CHAT));
    render(&app, 1060, 690)?;
    let _ = app.update(Msg::SearchChats(None));
    assert!(app.nav.filter == ChatFilter::All);
    Ok(())
}

#[tokio::test]
async fn discard_orders_after_inflight_save_and_removes_pending_changes() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(Msg::Paste(CHAT, "First".into()));
    let _ = app.update(Msg::Paste(PEER, "Keep this".into()));
    let writing = app.update(Msg::SaveDrafts);
    let _ = app.update(Msg::Paste(CHAT, " edit".into()));
    let _ = app.update(Msg::Open(Dialog::DiscardDraft(CHAT)));
    let delete = app.update(Msg::Save);
    let _ = app.update(Msg::SaveDrafts);
    let _ = app.update(result_of(delete).await?);
    let _ = app.update(result_of(writing).await?);
    assert!(app.draft_preview(CHAT).is_none());
    assert!(composer::prompt(&app.feed.editors[&CHAT]).is_empty());
    assert!(e.load_draft(CHAT).await?.text.is_empty());
    assert_eq!(e.load_draft(PEER).await?.text, "Keep this");
    assert_eq!(app.draft_preview(PEER).as_deref(), Some("Keep this"));
    Ok(())
}

#[tokio::test]
async fn select_several_drafts_then_clear_all_across_projects() -> AppResult<()> {
    use drafts::Scope;
    let (e, mut s) = fixture().await?;
    s.split = None;
    let other = e.create_chat(C, "Матеріали для статті").await?.id;
    let file = Attachment {
        preview: AttachmentPreview {
            name: "План.md".into(),
            size: 4,
            thumbnail: None,
        },
        body: AttachmentBody::Text("body".into()),
    };
    e.save_draft(other, "", Some(&[file])).await?;
    e.change_chat(PEER, ChatChange::Pin(true)).await?;
    e.save_draft(PEER, "Перевір висновки", None).await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(Msg::ChatFilter(ChatFilter::Drafts));
    let _ = app.update(Msg::Paste(CHAT, "Підготуй вступ".into()));
    let writing = app.update(Msg::SaveDrafts);
    let _ = app.update(Msg::Paste(CHAT, " для статті".into()));
    let click = |app: &App, x, y| {
        let p = Point::new(x, y);
        gesture(app, p, p)
    };
    assert!(click(&app, 110., 139.).is_empty());
    for (y, id) in [(188., other), (293., CHAT)] {
        let check = click(&app, 78., y);
        assert!(matches!(check.as_slice(), [Msg::CheckDraft(row, true)] if *row == id));
        let _ = app.update(check[0].clone());
    }
    assert_eq!(app.selection.chat, Some(CHAT));
    assert_eq!(app.nav.checked_drafts.len(), 2);
    capture(&app, 1320, 840, "drafts-selected")?;
    let selected = click(&app, 110., 139.);
    assert!(matches!(
        selected.as_slice(),
        [Msg::ReviewDrafts(Scope::Selected)]
    ));
    let _ = app.update(selected[0].clone());
    assert!(matches!(app.form.as_ref().map(|f| &f.dialog),
        Some(Dialog::DiscardDrafts(Scope::Selected, ids)) if ids.as_ref() == [other, CHAT]));
    capture(&app, 1060, 690, "confirm-selected")?;
    let _ = app.update(Msg::Close);
    assert_eq!(app.sidebar_drafts().len(), 3);
    assert_eq!(app.nav.checked_drafts.len(), 2);
    let _ = app.update(selected[0].clone());
    let delete = app.update(Msg::Save);
    let done = result_of(delete).await?;
    let reload = app.update(done);
    let _ = app.update(result_of(writing).await?);
    let _ = app.update(result_of(reload).await?);
    assert!(app.busy_composers.is_empty());
    assert!(app.nav.checked_drafts.is_empty());
    assert!(app.draft_preview(CHAT).is_none());
    assert!(e.load_draft(CHAT).await?.text.is_empty());
    assert!(e.load_draft(other).await?.files.is_empty());
    assert_eq!(app.sidebar_drafts().len(), 1);
    assert_eq!(e.load_draft(PEER).await?.text, "Перевір висновки");
    assert_eq!(e.list_messages(CHAT).await?.len(), 2);

    let _ = app.update(Msg::Paste(CHAT, "Знову".into()));
    let _ = app.update(Msg::SearchChats(Some("висновки".into())));
    let all = click(&app, 236., 177.);
    assert!(matches!(all.as_slice(), [Msg::ReviewDrafts(Scope::All)]));
    let _ = app.update(all[0].clone());
    assert!(matches!(app.form.as_ref().map(|f| &f.dialog),
        Some(Dialog::DiscardDrafts(Scope::All, ids)) if ids.len() == 2));
    capture(&app, 1060, 690, "confirm-all")?;
    let _ = app.update(Msg::Close);
    assert_eq!(app.sidebar_drafts().len(), 2);
    let _ = app.update(all[0].clone());
    // A new draft outside the confirmed set must survive.
    e.save_draft(other, "New draft", None).await?;
    let done = result_of(app.update(Msg::Save)).await?;
    let reload = app.update(done);
    let _ = app.update(result_of(reload).await?);
    assert_eq!(app.sidebar_drafts().len(), 1);
    assert_eq!(app.draft_preview(other).as_deref(), Some("New draft"));
    assert!(e.load_draft(PEER).await?.text.is_empty());
    assert!(app.draft_preview(CHAT).is_none());
    assert!(app.feed.data.prefs[&PEER].pinned);
    assert_eq!(app.selection.chat, Some(CHAT));
    Ok(())
}

#[tokio::test]
async fn busy_draft_prevents_the_entire_batch_and_retry_clears_both_panes() -> AppResult<()> {
    let (e, s) = fixture().await?;
    let (mut app, _) = App::boot(PathBuf::new());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, s).await?))));
    let _ = app.update(Msg::ChatFilter(ChatFilter::Drafts));
    for id in [CHAT, PEER] {
        let _ = app.update(Msg::Paste(id, "unsent".into()));
        let _ = app.update(Msg::CheckDraft(id, true));
    }
    let _ = app.update(Msg::CheckDraft(PEER, false));
    assert_eq!(app.nav.checked_drafts.len(), 1);
    save_pending(&mut app).await?;
    app.attachments.drafts.entry(CHAT).or_default().loading = 1;
    let _ = app.update(Msg::ReviewDrafts(drafts::Scope::All));
    let _ = app.update(Msg::Save);
    assert!(app.notice.is_some());
    assert!(!app.saving && app.busy_composers.is_empty());
    assert_eq!(app.sidebar_drafts().len(), 2);
    let _ = app.update(Msg::Attach(attachments::Input::Loaded(
        CHAT,
        Ok(Vec::new()),
    )));
    let done = result_of(app.update(Msg::Save)).await?;
    let _ = app.update(done);
    assert!(app.sidebar_drafts().is_empty());
    assert!(app.nav.checked_drafts.is_empty());
    assert!(e.draft_previews().await?.is_empty());
    assert_eq!(app.selection.split, Some(PEER));
    Ok(())
}

#[tokio::test]
async fn remote_settings_and_private_qr_render_in_both_languages() -> AppResult<()> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use p256::pkcs8::EncodePublicKey;
    use remote::Input;
    use remote_control::{DeviceAction, DeviceScope};
    let (engine, selection) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    app.tab = Tab::Settings;
    app.settings.section = settings::Section::Remote;
    app.engine = Some(engine.clone());
    assert!(app.remote.handle.is_none());
    let server = Arc::new(
        remote_control::RemoteControlHandle::start(
            RemoteControlSettings {
                mode: RemoteAccessMode::LoopbackOnly { port: 0 },
                ..Default::default()
            },
            engine,
            Arc::new(storage::InMemorySecretStore::default()),
        )
        .await?,
    );
    let mode = RemoteAccessMode::LoopbackOnly {
        port: server.local_addr().port(),
    };
    app.remote = remote::State::new(RemoteControlSettings {
        mode,
        ..Default::default()
    });
    assert!(server.cert_fingerprint().is_some());
    app.remote.handle = Some(server.clone());
    let failure = || AppError::RemoteControl("Test browser could not pair".into());
    let cert = reqwest::Certificate::from_der(server.certificate_der().ok_or_else(failure)?)
        .map_err(|_| failure())?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .add_root_certificate(cert)
        .build()
        .map_err(|_| failure())?;
    let link = server.issue_pairing_link(0).await?.0;
    let (url, ticket) = link.split_once("#ticket=").ok_or_else(failure)?;
    let public =
        p256::PublicKey::from_affine(p256::AffinePoint::GENERATOR).map_err(|_| failure())?;
    let pubkey = URL_SAFE_NO_PAD.encode(
        public
            .to_public_key_der()
            .map_err(|_| failure())?
            .as_bytes(),
    );
    let res = client
        .post(format!("{url}api/v1/auth/pair"))
        .header("User-Agent", "Android")
        .json(&serde_json::json!({"ticket":ticket,"pubkey":pubkey}))
        .send()
        .await
        .map_err(|_| failure())?;
    assert_eq!(res.status(), 202);
    let id = server.devices().first().ok_or_else(failure)?.id;
    let ws = app
        .feed
        .data
        .graph
        .workspaces
        .first()
        .ok_or_else(failure)?
        .id;
    for op in [
        DeviceAction::SetScope(DeviceScope::Projects(vec![ws])),
        DeviceAction::Trust,
    ] {
        let task = app.update(Msg::Remote(Input::Device(id, op)));
        let _ = app.update(result_of(task).await?);
    }
    assert!(server
        .devices()
        .iter()
        .any(|d| d.code.is_none() && d.key_bound && d.scope == DeviceScope::Projects(vec![ws])));
    for (lang, shot) in [
        (UiLanguage::English, "remote-en"),
        (UiLanguage::Ukrainian, "remote-uk"),
    ] {
        app.settings.values.ui_language = lang;
        capture(&app, 1320, 900, shot)?;
        capture(&app, 1120, 1320, &format!("{shot}-trusted"))?;
        let show = app.update(Msg::Remote(Input::ToggleQr));
        let _ = app.update(result_of(show).await?);
        assert!(app.remote.qr.is_some());
        // Exercise the full software compositor without writing a pairing image to disk.
        capture(&app, 1060, 1500, "")?;
        let renew = app.update(Msg::Remote(Input::NewQr));
        let _ = app.update(result_of(renew).await?);
        assert!(app.remote.qr.is_some());
        let hide = app.update(Msg::Remote(Input::ToggleQr));
        let _ = app.update(result_of(hide).await?);
        assert!(app.remote.qr.is_none());
    }
    server.stop().await;
    Ok(())
}

#[tokio::test]
async fn settings_sections_render_and_changes_survive_reload() -> AppResult<()> {
    use settings::{Input, Section};
    let (engine, selection) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    let _ = app.update(Msg::Ready(Ok((
        engine.clone(),
        engine.load_settings().await?,
    ))));
    app.loading = false;
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    let _ = app.update(Msg::Command(palette::Command::Open(Tab::Settings)));
    assert!(app.tab == Tab::Settings);
    app.diagnostics = Arc::new(Diagnostics {
        connections: vec![
            (ProviderKind::ChatGpt, true),
            (ProviderKind::Gemini, true),
            (ProviderKind::ClaudeDesktop, false),
        ],
        ..Diagnostics::default()
    });
    let _ = app.update(Msg::Settings(Input::Instructions(
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(Arc::new(
            "Use metric units.\nKeep examples short.".into(),
        ))),
    )));
    let save = app.update(Msg::Settings(Input::SaveInstructions));
    let _ = app.update(result_of(save).await?);
    let report = Arc::new(engine.agent_usage(A).await?);
    for source in [limits::Source::Codex, limits::Source::Claude] {
        let key = app.limits.request_id(source)?;
        let _ = app.update(Msg::Limits(limits::Input::Loaded(
            source,
            key,
            Ok(report.clone()),
        )));
    }
    for (section, shot) in [
        (Section::General, "general"),
        (Section::Appearance, "appearance"),
        (Section::Accounts, "accounts"),
        (Section::Routing, "routing"),
        (Section::Agents, "agents"),
        (Section::Remote, "remote"),
        (Section::Storage, "storage"),
        (Section::Updates, "updates"),
    ] {
        let _ = app.update(Msg::Settings(Input::Section(section)));
        if section == Section::Routing {
            let set = app.update(Msg::Settings(Input::Mode(EdgeMode::Auto { max_hops: 5 })));
            let _ = app.update(result_of(set).await?);
        }
        render(&app, 1060, 690)?;
        capture(&app, 1320, 840, shot)?;
    }
    let _ = app.update(Msg::Settings(Input::Section(Section::Appearance)));
    let policy = app.update(Msg::Settings(Input::UpdateCheck(UpdateCheck::OnStartup)));
    let _ = app.update(result_of(policy).await?);
    let first = app.update(Msg::Settings(Input::Shortcut(SendShortcut::CtrlEnter)));
    let mut colors = Vec::new();
    for preset in [
        ThemePreset::GraphiteTeal,
        ThemePreset::MinimalMono,
        ThemePreset::ObsidianAmber,
        ThemePreset::Nord,
    ] {
        let _ = app.update(Msg::Settings(Input::Theme(preset)));
        let accent = view::theme(app.settings.values.theme_preset)
            .palette()
            .primary;
        assert!(!colors.contains(&accent));
        colors.push(accent);
        render(&app, 1060, 690)?;
    }
    let _ = app.update(Msg::Settings(Input::Scale(FontScale::Large)));
    assert!(app.settings.scale() > 1.);
    let queued = app.update(result_of(first).await?);
    let _ = app.update(result_of(queued).await?);
    assert!(!app.settings.writing());
    capture(&app, 964, 627, "nord")?;
    let saved = engine.load_settings().await?;
    assert_eq!(saved.update_check, UpdateCheck::OnStartup);
    assert_eq!(saved.ui_font_scale, FontScale::Large);
    assert_eq!(saved.theme_preset, ThemePreset::Nord);
    assert_eq!(saved.send_shortcut, SendShortcut::CtrlEnter);
    assert_eq!(
        saved.global_instructions,
        "Use metric units.\nKeep examples short."
    );
    let old = &app.feed.data.graph.edges[0];
    let (id, mode) = (old.id, old.mode);
    let _ = app.update(Msg::EditEdge(Some(id)));
    assert_eq!(app.graph.editor.mode, mode);
    let _ = app.update(Msg::EditEdge(None));
    assert_eq!(app.graph.editor.mode, EdgeMode::Auto { max_hops: 5 });
    assert_eq!(app.graph.editor.hops, "5");
    let other = engine.get_agent(C).await?.workspace_id;
    let _ = app.update(Msg::Settings(Input::NewAgent(other)));
    assert_eq!(app.form.as_ref().and_then(|f| f.project), Some(other));
    let _ = app.update(Msg::Close);
    let _ = app.update(Msg::Open(Dialog::Agent(Some(C))));
    assert_eq!(app.form.as_ref().and_then(|f| f.project), Some(other));
    Ok(())
}

#[tokio::test]
async fn language_changes_immediately_and_survives_reopening() -> AppResult<()> {
    use settings::{Input, Section};
    let (engine, mut selection) = fixture().await?;
    let dir = tempfile::tempdir()?;
    let (mut app, _) = App::boot(dir.path().to_owned());
    app.engine = Some(engine.clone());
    selection.split = None;
    let _ = app.update(Msg::Loaded(Ok(Arc::new(
        Data::load(&engine, selection).await?,
    ))));
    assert_eq!(app.language(), UiLanguage::English);
    let _ = app.update(Msg::Tab(Tab::Settings));
    let save = app.update(Msg::Settings(Input::Language(UiLanguage::Ukrainian)));
    assert_eq!(app.language().tr("Settings"), "Налаштування");
    assert_eq!(app.language().tr("Drafts"), "Чернетки");
    assert_eq!(app.language().tr("Open Settings"), "Відкрити налаштування");
    assert_eq!(
        engine.load_settings().await?.ui_language,
        UiLanguage::English
    );
    let _ = app.update(result_of(save).await?);
    for (section, name) in [
        (Section::General, "general-uk"),
        (Section::Appearance, "appearance-uk"),
        (Section::Accounts, "accounts-uk"),
        (Section::Routing, "routing-uk"),
        (Section::Agents, "agents-uk"),
        (Section::Storage, "storage-uk"),
    ] {
        let _ = app.update(Msg::Settings(Input::Section(section)));
        capture(&app, 1060, 690, name)?;
    }
    for (tab, name) in [
        (Tab::Chats, "chats-uk"),
        (Tab::Inbox, "inbox-uk"),
        (Tab::Graph, "graph-uk"),
        (Tab::Logs, "logs-uk"),
    ] {
        let _ = app.update(Msg::Tab(tab));
        capture(&app, 1060, 690, name)?;
    }
    let _ = app.update(Msg::Palette(palette::Input::Toggle));
    let _ = app.update(Msg::Palette(palette::Input::Search("НАЛАШТУВАННЯ".into())));
    assert!(app.palette.as_ref().is_some_and(|p| p
        .items
        .iter()
        .any(|item| item.title == "Відкрити налаштування")));
    let _ = app.update(Msg::Palette(palette::Input::Enter));
    assert!(app.tab == Tab::Settings);
    let (mut reopened, _) = App::boot(dir.path().to_owned());
    let _ = reopened.update(Msg::Ready(Ok((
        engine.clone(),
        engine.load_settings().await?,
    ))));
    assert_eq!(reopened.language(), UiLanguage::Ukrainian);
    let save = reopened.update(Msg::Settings(Input::Language(UiLanguage::English)));
    assert_eq!(reopened.language().tr("Settings"), "Settings");
    let _ = reopened.update(result_of(save).await?);
    assert_eq!(
        engine.load_settings().await?.ui_language,
        UiLanguage::English
    );
    Ok(())
}
#[tokio::test]
async fn plugins_and_mcp_agent_binding_and_tabs_render() -> AppResult<()> {
    use orchestrator::PluginChange;
    use plugins::{Input, Section, SelectionItem};
    let (e, selection) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, selection).await?))));
    app.engine = Some(e.clone());
    let server = McpServerConfig {
        id: McpServerId(Uuid::now_v7()),
        name: "Project docs".into(),
        description: "Find references in the project documentation.".into(),
        transport: McpTransport::Http {
            url: "https://docs.example.org/mcp".into(),
            auth_secret_key: None,
        },
    };
    e.change_plugin(PluginChange::Server(server.clone()))
        .await?;
    let skill = SkillRecord {
        id: SkillId(Uuid::now_v7()),
        name: "Review".into(),
        description: "Review proposed changes.".into(),
        source: "local".into(),
        body: "Check documentation and examples.".into(),
    };
    e.change_plugin(PluginChange::Skill(skill.clone())).await?;
    let t = app.update(Msg::Tab(Tab::Plugins));
    let _ = app.update(result_of(t).await?);
    let t = app.update(Msg::Plugin(Input::Change(PluginChange::Bind(
        AgentMcpBinding {
            allowed_tools: None,
            agent_id: A,
            server_id: server.id,
            policy: McpApprovalPolicy::AskInInbox,
            model: None,
        },
    ))));
    let _ = app.update(result_of(t).await?);
    assert_eq!(app.plugins.active(A, None), vec!["Project docs"]);
    assert!(app.plugins.active(B, None).is_empty());
    app.plugins.catalog.tools.insert(
        server.id,
        vec![mcp::McpToolDescriptor {
            name: "search_docs".into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }],
    );
    let binding = app
        .plugins
        .catalog
        .bindings
        .iter_mut()
        .find(|b| b.agent_id == A && b.server_id == server.id)
        .ok_or_else(|| AppError::NotFound("binding".into()))?;
    binding.allowed_tools = Some(vec!["search_docs".into()]);
    app.plugins
        .catalog
        .tools
        .entry(server.id)
        .or_default()
        .push(mcp::McpToolDescriptor {
            name: "read_docs".into(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        });
    app.plugins.page.servers.push(mcp::registry::Entry {
        name: "org.example/docs".into(),
        description: "Documentation search".into(),
        version: "1.0".into(),
        remotes: vec![serde_json::json!({"type":"streamable-http"})],
        packages: vec![],
    });
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        for (section, label, item) in [
            (
                Section::Plugins,
                "plugins",
                Some(SelectionItem::Server(server.clone())),
            ),
            (
                Section::Skills,
                "skills",
                Some(SelectionItem::Skill(skill.clone())),
            ),
            (Section::Registry, "registry", None),
        ] {
            app.plugins.section = section;
            app.plugins.select(item);
            capture(&app, 1320, 900, &format!("{label}-{suffix}"))?;
            capture(&app, 1060, 690, "")?;
        }
    }
    Ok(())
}
#[tokio::test]
async fn api_services_tiny_skia_and_isolated_agent() -> AppResult<()> {
    use api::Input as Api;
    let (engine, s) = fixture().await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    app.feed.replace(Data::load(&engine, s).await?);
    app.selection = s;
    let loaded = result_of(app.update(Msg::Api(Api::Open))).await?;
    let _ = app.update(loaded);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let router=axum::Router::new().route("/v1beta/models",axum::routing::get(||async{
        axum::Json(serde_json::json!({"models":[{"name":"models/gemini-4-neon","displayName":"Gemini Neon"}]}))
    })).route("/v1beta/models/gemini-4-neon:streamGenerateContent",axum::routing::post(||async{
        let frame=serde_json::json!({
            "candidates":[{"content":{"parts":[{"text":"У звіті порівняй витрати за березень і квітень. Окремо покажи, як змінилася середня вартість відповіді."}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":1240,"cachedContentTokenCount":400,"candidatesTokenCount":120,"thoughtsTokenCount":40,"totalTokenCount":1400}
        });
        ([("content-type","text/event-stream")],format!("data: {frame}\n\n"))
    }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let _ = app.update(Msg::Api(Api::Base(endpoint)));
    let _ = app.update(Msg::Api(Api::Name("Research".into())));
    let _ = app.update(Msg::Api(Api::Vendor(ApiVendor::Gemini)));
    let _ = app.update(Msg::Api(Api::Key(" ".to_string().into())));
    let failed = result_of(app.update(Msg::Api(Api::Save))).await?;
    let _ = app.update(failed);
    assert!(app.notice.is_some() && app.api.key.is_empty());
    let retry_id = app
        .api
        .editing
        .ok_or_else(|| AppError::NotFound("retry profile".into()))?;
    let _ = app.update(Msg::Api(Api::Key(Uuid::now_v7().to_string().into())));
    let saved = result_of(app.update(Msg::Api(Api::Save))).await?;
    let _ = app.update(saved);
    assert!(app.api.key.is_empty());
    assert_eq!(app.api.editing, Some(retry_id));
    assert_eq!(engine.list_api_services().await?.len(), 1);
    let tested = result_of(app.update(Msg::Api(Api::Test))).await?;
    let _ = app.update(tested);

    let p = app
        .api
        .profiles
        .first()
        .ok_or_else(|| AppError::NotFound("profile".into()))?;
    assert!(p.configured);
    let id = p.config.id;
    let model = ModelId("gemini-4-neon".into());
    assert_eq!(p.models.len(), 1);
    assert_eq!(p.models[0].model_id, model);
    for (lang, name) in [
        (UiLanguage::English, "api-en"),
        (UiLanguage::Ukrainian, "api-uk"),
    ] {
        app.settings.values.ui_language = lang;
        capture(&app, 1320, 900, name)?;
    }
    let _ = app.update(Msg::Api(Api::Key(Uuid::now_v7().to_string().into())));
    let _ = app.update(Msg::Settings(settings::Input::Section(
        settings::Section::Agents,
    )));
    assert!(app.api.key.is_empty());
    let _ = app.update(Msg::Open(Dialog::Agent(None)));
    let _ = app.update(Msg::Name("Analyst".into()));
    for input in [
        Api::Channel,
        Api::AgentVendor(ApiVendor::Gemini),
        Api::Select(id),
        Api::Model(model.clone()),
    ] {
        let _ = app.update(Msg::Api(input));
    }
    capture(&app, 1200, 800, "api-agent")?;
    let f = app
        .form
        .as_ref()
        .ok_or_else(|| AppError::NotFound("form".into()))?;
    let Action::Agent(a, true) = f.submit(&app.feed.data)? else {
        return Err(AppError::Validation("expected agent".into()));
    };
    assert_eq!(
        a.auth_mode,
        AuthMode::ApiKey {
            secret_key_name: id.secret_key()
        }
    );
    assert_eq!(a.selected_model, Some(model));
    engine.create_agent(&a).await?;
    engine.update_agent_position(a.id, 320., 184.).await?;
    engine
        .create_edge(A, a.id, EdgeMode::RequireApproval, None)
        .await?;
    let chat = engine.create_chat(a.id, "API research").await?;
    engine
        .send_user_message(chat.id, "Що варто додати до звіту?")
        .await?;
    engine.wait_idle().await;
    server.abort();
    let totals = engine.api_spending().await?;
    assert_eq!(totals[&id].usage.cost_nanos, 4_980_000);
    app.form = None;
    app.selection = Selection {
        project: Some(a.workspace_id),
        agent: Some(a.id),
        chat: Some(chat.id),
        split: None,
    };
    app.feed.replace(Data::load(&engine, app.selection).await?);
    app.tab = Tab::Chats;
    assert_eq!(app.feed.data.api_usage.len(), 1);
    capture(&app, 1320, 840, "api-chat")?;
    let loaded = result_of(app.update(Msg::Api(Api::Open))).await?;
    let _ = app.update(loaded);
    assert_eq!(app.api.profiles[0].spending, totals[&id]);
    capture(&app, 1320, 930, "api-spending-uk")?;
    app.settings.values.ui_language = UiLanguage::English;
    capture(&app, 1320, 930, "api-spending-en")?;
    app.settings.values.ui_language = UiLanguage::Ukrainian;
    app.tab = Tab::Graph;
    capture(&app, 1320, 840, "api-graph")?;
    app.tab = Tab::Settings;
    let _ = app.update(Msg::Open(Dialog::RemoveApi(id)));
    capture(&app, 1060, 690, "delete-api")?;
    let _ = app.update(Msg::Close);
    assert!(engine
        .list_api_services()
        .await?
        .iter()
        .any(|s| s.config.id == id && s.configured));
    let _ = app.update(Msg::Open(Dialog::RemoveApi(id)));
    let done = result_of(app.update(Msg::Save)).await?;
    assert!(matches!(done, Msg::Done(Ok(Effect::ApiDeleted(profile)), true, _) if profile == id));
    let _ = app.update(done);
    assert!(app.api.profiles.is_empty() && app.api.editing.is_none());
    assert!(engine.list_api_services().await?.is_empty());
    assert_eq!(engine.get_chat(chat.id).await?.agent_id, a.id);
    Ok(())
}

#[tokio::test]
async fn knowledge_in_chat_graph_and_bilingual_editor() -> AppResult<()> {
    use kb::Input;
    let (e, selection) = fixture().await?;
    let c = KnowledgeCollection {
        id: KnowledgeBaseId(Uuid::now_v7()),
        workspace_id: selection.project,
        name: "Research notes".into(),
        description: "Pilot · Q4".into(),
        embedding: EmbeddingBackend::LocalOffline,
        canvas_x: -340.,
        canvas_y: 0.,
        created_at: 1,
    };
    e.save_knowledge_base(&c).await?;
    e.link_knowledge_agent(KnowledgeAgentLink {
        collection_id: c.id,
        agent_id: A,
        top_k: 5,
    })
    .await?;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(e.clone());
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, selection).await?))));
    let msg =
        result_of(app.update(Msg::Kb(Input::FromChat(MessageId(Uuid::from_u128(10)))))).await?;
    let _ = app.update(msg);
    assert!(app.tab == Tab::Knowledge && app.kb.editing == Some(c.id));
    let saved = result_of(app.update(Msg::Kb(Input::SaveMessage))).await?;
    let _ = app.update(saved);
    let _ = app.update(Msg::Loaded(Ok(Arc::new(Data::load(&e, selection).await?))));
    let loaded = result_of(app.update(Msg::Tab(Tab::Knowledge))).await?;
    let _ = app.update(loaded);
    assert_eq!(app.kb.docs.len(), 1);
    let search = result_of(app.update(Msg::Kb(Input::Query("retention".into())))).await?;
    let _ = app.update(search);
    assert_eq!(app.kb.hits.len(), 1);
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        app.tab = Tab::Knowledge;
        capture(&app, 1320, 840, &format!("knowledge-{suffix}"))?;
        render(&app, 1060, 690)?;
        app.tab = Tab::Graph;
        let _ = app.update(Msg::Kb(Input::Graph(c.id)));
        let board = graph::Board::new(lang, &app.feed.data, &app.graph);
        let cam = graph::Camera {
            scale: 0.75,
            pan: iced::Vector::new(112., 78.),
        };
        let pointer = cam.screen(board.kb_positions[&c.id] + iced::Vector::new(18., 18.));
        assert_eq!(board.kb_hit(cam, pointer), Some(c.id));
        capture(&app, 1320, 840, &format!("knowledge-graph-{suffix}"))?;
        app.tab = Tab::Chats;
        render(&app, 1060, 690)?;
    }
    let moved = result_of(app.update(Msg::Kb(Input::Move(c.id, Point::new(87., -13.))))).await?;
    let _ = app.update(moved);
    assert_eq!(e.list_knowledge_bases().await?[0].canvas_y, -13.);
    Ok(())
}

#[tokio::test]
async fn svg_navigation_renders_every_screen_in_both_languages() -> AppResult<()> {
    let (engine, mut selection) = fixture().await?;
    selection.split = None;
    let (mut app, _) = App::boot(std::env::temp_dir());
    app.engine = Some(engine.clone());
    capture(&app, 1060, 690, "icons-empty")?;
    app.feed.replace(Data::load(&engine, selection).await?);
    app.selection = selection;
    for (lang, suffix) in [(UiLanguage::English, "en"), (UiLanguage::Ukrainian, "uk")] {
        app.settings.values.ui_language = lang;
        for (tab, name) in [
            (Tab::Chats, "chats"),
            (Tab::Graph, "graph"),
            (Tab::Inbox, "inbox"),
            (Tab::Logs, "logs"),
            (Tab::Knowledge, "knowledge"),
            (Tab::Plugins, "plugins"),
            (Tab::Settings, "settings"),
        ] {
            app.tab = tab;
            capture(&app, 1200, 780, &format!("icons-{name}-{suffix}"))?;
        }
    }
    Ok(())
}
