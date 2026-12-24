use super::*;
use graph::{Board, Camera, Graph};
use iced::Vector;
use iced_widget::runtime::UserInterface;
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
    action.run(engine.clone(), std::env::temp_dir()).await?;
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
    let all = Board::new(&d, &g);
    assert_eq!(all.positions.len(), 3);
    assert_eq!(all.hit(zoomed, screen), Some(B));
    assert_eq!(all.hit(cam, cam.screen(Point::new(260., 40.))), None);
    let ws = s
        .project
        .ok_or_else(|| AppError::NotFound("project".into()))?;
    g.switch(GraphScope::Project(ws));
    let local = Board::new(&d, &g);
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
    let board = Board::new(&data, &g);
    let bounds = iced::Rectangle::new(Point::new(10., 85.), Size::new(1500., 750.));
    let local = cam.screen(board.positions[&C] + Vector::new(30., 20.));
    let start = bounds.position() + Vector::new(local.x, local.y);
    let end = start + Vector::new(60., 30.);
    let mut state = graph::Gesture::default();
    let mut input = |event, p| {
        board
            .update(
                &mut state,
                canvas::Event::Mouse(event),
                bounds,
                Cursor::Available(p),
            )
            .1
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
        .run(engine.clone(), std::env::temp_dir())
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
        .run(engine.clone(), dir.path().to_owned())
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
        .run(engine.clone(), dir.path().to_owned())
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
        data::diagnostics(path.clone(), file, 50).await?;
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
    let theme = view::theme();
    let _interaction = ui.draw(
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
    renderer.draw::<&str>(
        &mut pix.as_mut(),
        &mut mask,
        &Viewport::with_physical_size(Size::new(w, h), 1.),
        &[iced::Rectangle::with_size(size)],
        theme.palette().background,
        &[],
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

#[tokio::test]
async fn mouse_drags_pins_and_groups_without_opening_the_chat() -> AppResult<()> {
    use iced::futures::StreamExt;
    use iced_widget::runtime::{task::into_stream, Action as RuntimeAction};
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
    let top = Point::new(118., 143.);
    let second = Point::new(118., 177.);
    assert!(matches!(
        gesture(&app, top, Point::new(120., 144.)).as_slice(),
        [Msg::ChooseChat(PEER)]
    ));
    assert!(matches!(
        gesture(&app, top, Point::new(118., 185.)).as_slice(),
        [Msg::DropChat(PEER, ChatChange::PinAfter(CHAT))]
    ));
    assert!(matches!(
        gesture(&app, second, Point::new(118., 135.)).as_slice(),
        [Msg::DropChat(CHAT, ChatChange::PinBefore(PEER))]
    ));
    assert!(gesture(&app, top, Point::new(540., 143.)).is_empty());
    let drop = gesture(&app, Point::new(118., 290.), Point::new(118., 359.));
    assert!(
        matches!(drop.as_slice(), [Msg::DropChat(PEER,ChatChange::Group(ChatGroup::Project(ws)))] if *ws==empty)
    );
    let button = Point::new(288., 143.);
    let menu = gesture(&app, button, button);
    assert!(matches!(menu.as_slice(), [Msg::Options(PEER, _)]));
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
    let Some(RuntimeAction::Output(Msg::Open(Dialog::Organize(PEER, anchor)))) =
        actions.next().await
    else {
        return Err(AppError::NotFound("Chat menu anchor".into()));
    };
    assert!(anchor.contains(button));
    let _ = app.update(Msg::Open(Dialog::Organize(PEER, anchor)));
    let pin = Point::new(317., 246.);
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
    let first = Point::new(112., 222.);
    assert!(matches!(gesture(&app,first,first).as_slice(),[Msg::Expand(k,false)] if k==&key));
    assert!(
        matches!(gesture(&app,first,Point::new(112.,334.)).as_slice(),[Msg::MoveGroup(k,Placement::After(a))] if k==&key && a==&target)
    );
    assert!(
        matches!(gesture(&app,first,Point::new(112.,109.)).as_slice(),[Msg::MoveGroup(k,Placement::Pinned)] if k==&key)
    );
    assert!(gesture(&app, first, Point::new(650., 350.)).is_empty());
    let more = Point::new(288., 222.);
    assert!(matches!(gesture(&app,more,more).as_slice(),[Msg::GroupOptions(k,_)] if k==&key));
    let _ = app.update(Msg::Open(Dialog::GroupOptions(
        key.clone(),
        iced::Rectangle {
            x: 273.,
            y: 207.,
            width: 30.,
            height: 30.,
        },
    )));
    render(&app, 1060, 690)?;
    let pin = Point::new(299., 297.);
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
    let theme = view::theme();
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
    renderer.draw::<&str>(
        &mut pix.as_mut(),
        &mut mask,
        &viewport,
        &[Rectangle::with_size(size)],
        theme.palette().background,
        &[],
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
    renderer.draw::<&str>(
        &mut pix.as_mut(),
        &mut mask,
        &viewport,
        &[Rectangle::with_size(size)],
        theme.palette().background,
        &[],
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
        renderer.draw::<&str>(
            &mut pix.as_mut(),
            &mut mask,
            &viewport,
            &[strip],
            theme.palette().background,
            &[],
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
        y,
        width: 30.,
        height: 30.,
    };
    // Tiny Skia can damage exactly the antialiased bounds of an ellipsis
    // behind the menu, including the half-pixel left edge.
    let strip = |y| iced::Rectangle {
        x: 281.5,
        y,
        width: 13.,
        height: 58.,
    };
    check_menu_paint(
        &mut app,
        Dialog::Organize(PEER, anchor(128.)),
        Point::new(288., 143.),
        strip(174.),
    )?;
    check_menu_paint(
        &mut app,
        Dialog::GroupOptions(key, anchor(207.)),
        Point::new(288., 222.),
        strip(254.),
    )
}

async fn result_of(task: Task<Msg>) -> AppResult<Msg> {
    use iced::futures::StreamExt;
    use iced_widget::runtime::{task::into_stream, Action};
    let mut stream = into_stream(task).ok_or_else(|| AppError::NotFound("task".into()))?;
    match stream.next().await {
        Some(Action::Output(msg)) => Ok(msg),
        _ => Err(AppError::NotFound("task result".into())),
    }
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
        assert!(!app.sending.contains(&PEER));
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
    use iced_widget::runtime::{task::into_stream, window::Action as Window, Action as Runtime};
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
                        Some(Runtime::Window(Window::ChangeMode(_, Mode::Fullscreen)))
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
    let theme = view::theme();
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
        renderer.draw::<&str>(
            &mut pix.as_mut(),
            &mut mask,
            &iced_widget::graphics::Viewport::with_physical_size(Size::new(1060, 690), 1.),
            &[iced::Rectangle::with_size(size)],
            theme.palette().background,
            &[],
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
        Some(Runtime::Window(Window::ChangeMode(_, Mode::Windowed)))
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
    use iced_widget::runtime::{task::into_stream, Action as Runtime};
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
    use iced_widget::runtime::{clipboard, task::into_stream, Action as Runtime};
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
    let mut edge = engine
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .edges
        .into_iter()
        .find(|e| e.source_agent_id == A)
        .ok_or_else(|| AppError::NotFound("edge".into()))?;
    edge.mode = EdgeMode::RequireApproval;
    engine.update_edge(edge).await?;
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
    let _ = app.update(Msg::Tab(Tab::Chats));
    capture(&app, 1320, 840, "unread")?;
    Ok(())
}
