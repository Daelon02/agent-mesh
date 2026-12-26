mod common;

use common::*;
use core_domain::*;
use orchestrator::{
    ApprovalDecision, GraphScope, OrchestratorEvent as Event, ProviderFactory, ProviderRegistry,
};
use providers::ProviderHealth;
use std::sync::atomic::Ordering;

const AUTO: EdgeMode = EdgeMode::Auto { max_hops: 2 };

#[tokio::test]
async fn oauth_reopens_documents_and_limits_replay_to_recent_completed_turns() -> AppResult<()> {
    use orchestrator::MeshOrchestrator;
    use std::sync::Arc;
    use storage::SqliteRepository;
    let dir = tempfile::tempdir()?;
    let url = format!("sqlite://{}", dir.path().join("history.db").display());
    let probe = Arc::new(Probe::default());
    let factory = Arc::new(Factory(probe.clone()));
    let engine = MeshOrchestrator::new(
        Arc::new(SqliteRepository::connect_and_migrate(&url).await?),
        factory.clone(),
    );
    let ws = engine.create_workspace("local").await?.id;
    engine
        .create_agent(&agent(B, ws, ProviderKind::ChatGpt))
        .await?;
    let chat = engine.create_chat(B, "files").await?.id;
    let documents = ["file.pdf", "readme.docx", "note.txt"]
        .into_iter()
        .map(|name| {
            let content = "зразок".repeat(900);
            Attachment {
                preview: AttachmentPreview {
                    name: name.into(),
                    size: content.len() as u32,
                    thumbnail: None,
                },
                body: AttachmentBody::Text(content.into()),
            }
        })
        .collect();
    engine
        .send_with_attachments(chat, "read", documents)
        .await?;
    engine.wait_idle().await;
    drop(engine);
    let engine = MeshOrchestrator::new(
        Arc::new(SqliteRepository::connect_and_migrate(&url).await?),
        factory,
    );
    for question in ["details", "again"] {
        engine.send_user_message(chat, question).await?;
        engine.wait_idle().await;
    }
    {
        let calls = probe.calls.lock().await;
        assert!(calls[0].history.is_empty());
        let first = &calls[1].history[0].0;
        assert!(
            first.contains("file.pdf")
                && first.contains("readme.docx")
                && first.contains("note.txt")
        );
        assert!(first.contains("зразок") && first.len() < calls[0].prompt.len());
        assert_eq!(calls[2].history.len(), 2);
        assert_eq!(calls[2].history[1].0, "details");
    }
    for question in ["🦀".repeat(36_000), "recent".into(), "current".into()] {
        engine.send_user_message(chat, &question).await?;
        engine.wait_idle().await;
    }
    let calls = probe.calls.lock().await;
    let huge = &calls[4].history;
    assert_eq!(huge.len(), 1);
    assert!(huge[0].0.len() + huge[0].1.len() <= 256 * 1024);
    assert!(huge[0].0.ends_with('🦀') && huge[0].1.ends_with("🦀)"));
    assert_eq!(
        calls[5].history,
        vec![("recent".into(), "ChatGpt(recent)".into())]
    );
    Ok(())
}

#[tokio::test]
async fn auto_routes_across_projects_and_rejects_global_cycles() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let ab = e
        .create_edge(
            A,
            B,
            AUTO,
            Some("From {{source_agent}}: {{content}}".into()),
        )
        .await?;
    let bc = e.create_edge(B, C, AUTO, None).await?;
    assert_eq!(ab.workspace_id, Some(mesh.project));
    assert_eq!(bc.workspace_id, None);
    assert!(matches!(
        e.create_edge(C, A, AUTO, None).await,
        Err(AppError::Graph(_))
    ));
    assert!(matches!(
        e.create_edge(B, B, AUTO, None).await,
        Err(AppError::Graph(_))
    ));
    assert!(matches!(
        e.create_edge(A, B, AUTO, None).await,
        Err(AppError::Graph(_))
    ));
    let source = mesh.send("hello").await?;
    let global = e.graph_snapshot(GraphScope::AllProjects).await?;
    assert_eq!(
        (
            global.workspaces.len(),
            global.nodes.len(),
            global.edges.len()
        ),
        (2, 3, 2)
    );
    assert!(global.nodes.iter().all(|n| n.state == RunState::Completed));
    let local = e.graph_snapshot(GraphScope::Project(mesh.project)).await?;
    assert_eq!(local.nodes.len(), 2);
    assert_eq!(local.edges.len(), 1);
    assert_eq!(local.edges[0].id, ab.id);
    let dest = e.graph_snapshot(GraphScope::Project(mesh.other)).await?;
    assert_eq!(dest.nodes.len(), 1);
    assert!(dest.edges.is_empty());
    let calls = mesh.probe.calls.lock().await;
    assert_eq!(
        calls.iter().map(|call| call.agent).collect::<Vec<_>>(),
        [A, B, C]
    );
    assert_eq!(calls[1].prompt, "From Antigravity: Antigravity(hello)");
    assert_eq!(
        calls[2].prompt,
        "ChatGpt(From Antigravity: Antigravity(hello))"
    );
    drop(calls);
    let chats = e.list_chats(B).await?;
    assert_eq!(chats.len(), 1);
    let messages = e.list_messages(chats[0].id).await?;
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0].origin,
        MessageOrigin::Forwarded {
            source_message_id: source,
            source_edge_id: ab.id
        }
    );
    assert_eq!(messages[1].role, MessageRole::Assistant);
    assert_eq!(messages[1].origin, MessageOrigin::Direct);
    Ok(())
}

#[tokio::test]
async fn auto_hops_use_path_depth_and_fan_in_serializes_a_busy_target() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    e.create_edge(A, B, AUTO, None).await?;
    let mut bc = e
        .create_edge(B, C, EdgeMode::Auto { max_hops: 1 }, None)
        .await?;
    mesh.send("limited").await?;
    assert_eq!(mesh.probe.calls.lock().await.len(), 2);
    assert!(e.list_chats(C).await?.is_empty());
    bc.mode = AUTO;
    e.update_edge(bc).await?;
    e.create_edge(A, C, AUTO, None).await?;
    let chat = e.create_chat(C, "busy").await?.id;
    let mut rx = e.subscribe();
    let run = e.send_user_message(chat, "pause").await?;
    first_delta(&mut rx, run).await?;
    let source = e.send_user_message(mesh.chat, "fork").await?;
    first_delta(&mut rx, source).await?;
    // Wait until both branches have selected the busy destination.
    let mut queued = Vec::new();
    tokio::time::timeout(LIMIT, async {
        while queued.len() < 2 {
            let event = rx
                .recv()
                .await
                .map_err(|_| AppError::Provider("lost event".into()))?;
            if let Event::ForwardingQueued {
                target_chat_id,
                source_message_id,
                ..
            } = event
            {
                assert_eq!(target_chat_id, chat);
                queued.push(source_message_id);
            }
        }
        AppResult::Ok(())
    })
    .await
    .map_err(|_| AppError::Provider("missing queue events".into()))??;
    let newer = e.create_chat(C, "separate conversation").await?;
    e.cancel_run(chat).await?;
    mesh.idle().await?;
    assert!(e.list_messages(newer.id).await?.is_empty());
    let messages = e.list_messages(chat).await?;
    assert_eq!(
        messages
            .iter()
            .filter_map(|m| match m.origin {
                MessageOrigin::Forwarded {
                    source_message_id, ..
                } => Some(source_message_id),
                MessageOrigin::Direct => None,
            })
            .collect::<Vec<_>>(),
        queued
    );
    assert_eq!(
        messages
            .iter()
            .filter(|m| m.role == MessageRole::Assistant)
            .count(),
        2
    );
    Ok(())
}

#[tokio::test]
async fn manual_target_validation_and_idempotence_even_during_generation() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let edge = e
        .create_edge(A, B, EdgeMode::Manual, Some("pause".into()))
        .await?;
    let first = e.create_chat(B, "first").await?.id;
    let last = e.create_chat(B, "last").await?.id;
    let source = mesh.send("direct").await?;
    assert_eq!(mesh.probe.calls.lock().await.len(), 1);
    assert!(matches!(
        e.forward_message(source, edge.id, Some(mesh.chat)).await,
        Err(AppError::Graph(_))
    ));
    let mut rx = e.subscribe();
    let (a, b) = tokio::join!(
        e.forward_message(source, edge.id, Some(first)),
        e.forward_message(source, edge.id, Some(first))
    );
    let ids = [a?, b?];
    assert_eq!(ids.iter().flatten().count(), 1);
    let run = ids
        .into_iter()
        .flatten()
        .next()
        .ok_or_else(|| AppError::NotFound("run".into()))?;
    first_delta(&mut rx, run).await?;
    assert!(e.list_messages(last).await?.is_empty());
    assert_eq!(e.forward_message(source, edge.id, Some(first)).await?, None);
    e.cancel_run(first).await?;
    mesh.idle().await?;
    assert_eq!(e.forward_message(source, edge.id, None).await?, None);
    assert!(e.list_messages(last).await?.is_empty());
    assert_eq!(mesh.probe.calls.lock().await.len(), 2);
    let mut updated = edge;
    updated.transform_template = None;
    let edge = e.update_edge(updated).await?;
    let bc = e.create_edge(B, C, EdgeMode::Manual, None).await?;
    let next = mesh.send("next").await?;
    e.forward_message(next, edge.id, None).await?;
    mesh.idle().await?;
    let messages = e.list_messages(last).await?;
    assert_eq!(messages.len(), 2);
    assert!(e.list_chats(C).await?.is_empty());
    e.forward_message(messages[1].id, bc.id, None).await?;
    mesh.idle().await?;
    assert_eq!(e.list_chats(C).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn approval_is_explicit_retryable_scoped_and_invalidated_on_delete() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut rx = e.subscribe();
    e.create_edge(A, B, AUTO, None).await?;
    let bc = e.create_edge(B, C, EdgeMode::RequireApproval, None).await?;
    mesh.send("ask").await?;
    let pending = e.list_pending_approvals().await;
    assert_eq!(pending.len(), 1);
    let source = pending[0].source_message_id;
    let all = e.graph_snapshot(GraphScope::AllProjects).await?;
    assert_eq!(all.pending_approvals, pending);
    assert!(all
        .nodes
        .iter()
        .any(|n| n.agent.id == B && matches!(n.state, RunState::PendingApproval { .. })));
    assert!(e
        .graph_snapshot(GraphScope::Project(mesh.project))
        .await?
        .pending_approvals
        .is_empty());
    assert!(e.forward_message(source, bc.id, None).await.is_err());
    assert!(e
        .approve_forwarding(source, bc.id, Some(mesh.chat))
        .await
        .is_err());
    assert_eq!(e.list_pending_approvals().await, pending);
    assert!(e.approve_forwarding(source, bc.id, None).await?.is_some());
    assert_eq!(e.approve_forwarding(source, bc.id, None).await?, None);
    mesh.idle().await?;
    assert!(e.list_pending_approvals().await.is_empty());
    mesh.send("reject").await?;
    let other = e.list_pending_approvals().await[0];
    e.reject_forwarding(other.source_message_id, bc.id).await?;
    assert!(matches!(
        e.approve_forwarding(other.source_message_id, bc.id, None)
            .await,
        Err(AppError::NotFound(_))
    ));
    assert_eq!(
        mesh.probe
            .calls
            .lock()
            .await
            .iter()
            .filter(|call| call.agent == C)
            .count(),
        1
    );
    mesh.send("delete").await?;
    e.delete_workspace(mesh.other).await?;
    assert!(e.list_pending_approvals().await.is_empty());
    let mut decisions = Vec::new();
    let mut created = 0;
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::PendingApprovalCreated { .. } => created += 1,
            Event::PendingApprovalResolved { decision, .. } => decisions.push(decision),
            _ => {}
        }
    }
    assert_eq!(created, 3);
    assert_eq!(
        decisions,
        [
            ApprovalDecision::Approved,
            ApprovalDecision::Rejected,
            ApprovalDecision::Invalidated
        ]
    );
    Ok(())
}

#[tokio::test]
async fn each_approval_gates_one_hop_and_preserves_depth() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let ab = e.create_edge(A, B, EdgeMode::RequireApproval, None).await?;
    let bc = e.create_edge(B, C, EdgeMode::RequireApproval, None).await?;
    let source = mesh.send("review").await?;
    assert!(e.list_chats(B).await?.is_empty());
    assert_eq!(
        e.graph_snapshot(GraphScope::Project(mesh.project))
            .await?
            .pending_approvals
            .len(),
        1
    );
    e.approve_forwarding(source, ab.id, None).await?;
    mesh.idle().await?;
    let pending = e.list_pending_approvals().await;
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].edge_id, pending[0].hop), (bc.id, 1));
    assert!(e.list_chats(C).await?.is_empty());
    e.approve_forwarding(pending[0].source_message_id, bc.id, None)
        .await?;
    mesh.idle().await?;
    assert!(e.list_pending_approvals().await.is_empty());
    assert_eq!(
        mesh.probe
            .calls
            .lock()
            .await
            .iter()
            .map(|c| c.agent)
            .collect::<Vec<_>>(),
        [A, B, C]
    );

    let mut limited = bc;
    limited.mode = EdgeMode::Auto { max_hops: 1 };
    e.update_edge(limited).await?;
    let source = mesh.send("limited").await?;
    e.approve_forwarding(source, ab.id, None).await?;
    mesh.idle().await?;
    assert_eq!(mesh.probe.calls.lock().await.len(), 5);
    Ok(())
}

#[tokio::test]
async fn drains_bounded_channel_persists_binding_and_commits_only_stream_output() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut rx = e.subscribe();
    let reply = mesh.send("burst").await?;
    let mut deltas = Vec::new();
    let mut stages = Vec::new();
    let mut committed = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::RunProgress { chat_id, stage, .. } if chat_id == mesh.chat => stages.push(stage),
            Event::MessageDelta { text, .. } => deltas.push(text.to_string()),
            Event::MessageCommitted { message, .. } => committed.push(message),
            _ => {}
        }
    }
    assert_eq!(
        stages,
        [
            providers::ReplyStage::Connecting,
            providers::ReplyStage::Saving
        ]
    );
    assert_eq!(deltas, (0..128).map(|n| n.to_string()).collect::<Vec<_>>());
    assert_eq!(committed.len(), 2);
    assert_eq!(committed[1].content, "Antigravity(burst)");
    assert_eq!(committed[1].id, reply);
    let thread = e.get_chat(mesh.chat).await?.external_thread_id;
    assert!(thread.is_some());
    mesh.send("another").await?;
    let calls = mesh.probe.calls.lock().await;
    assert!(calls[0].thread.is_none());
    assert_eq!(calls[1].thread, thread);
    assert_eq!(calls[1].system.as_deref(), Some("instruction"));
    assert_eq!(calls[1].model, Some(ModelId("selected".into())));
    Ok(())
}

#[tokio::test]
async fn concurrent_admission_is_chat_scoped_and_cancel_or_failure_never_routes() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut rx = e.subscribe();
    e.create_edge(A, B, AUTO, None).await?;
    let (a, b) = tokio::join!(
        e.send_user_message(mesh.chat, "pause"),
        e.send_user_message(mesh.chat, "pause")
    );
    let run = match (a, b) {
        (Ok(id), Err(AppError::Validation(_))) | (Err(AppError::Validation(_)), Ok(id)) => id,
        _ => return Err(AppError::Validation("expected one accepted run".into())),
    };
    first_delta(&mut rx, run).await?;
    assert!(e.get_chat(mesh.chat).await?.external_thread_id.is_some());
    assert!(e.delete_chat(mesh.chat).await.is_err());
    assert_eq!(e.list_messages(mesh.chat).await?.len(), 1);
    let other = e.create_chat(A, "second").await?;
    let second = e.send_user_message(other.id, "pause").await?;
    first_delta(&mut rx, second).await?;
    let another = e.get_chat(other.id).await?;
    assert_ne!(
        another.external_thread_id,
        e.get_chat(mesh.chat).await?.external_thread_id
    );
    e.cancel_run(mesh.chat).await?;
    e.cancel_run(other.id).await?;
    mesh.idle().await?;
    assert_eq!(e.list_messages(mesh.chat).await?.len(), 1);
    assert!(e
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .nodes
        .iter()
        .any(|n| n.agent.id == A && n.state == RunState::Cancelled));
    e.send_user_message(mesh.chat, "fail").await?;
    mesh.idle().await?;
    assert_eq!(e.list_messages(mesh.chat).await?.len(), 2);
    assert!(e.list_chats(B).await?.is_empty());
    let snapshot = e.graph_snapshot(GraphScope::AllProjects).await?;
    assert!(snapshot
        .nodes
        .iter()
        .any(|n| matches!(&n.state, RunState::Failed {message} if !message.contains("sensitive"))));
    Ok(())
}

#[tokio::test]
async fn delegates_models_health_login_and_catalog_updates() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    assert!(e.create_workspace(" ").await.is_err());
    assert!(e.send_user_message(mesh.chat, " ").await.is_err());
    let mut rx = e.subscribe();
    let models = e.refresh_models(B).await?;
    assert_eq!(models, e.load_cached_models(B).await?);
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::ModelsUpdated { agent_id: B, .. })
    ));
    assert_eq!(e.agent_health(A).await?, ProviderHealth::Ready);
    e.open_login_browser(B).await?;
    assert_eq!(mesh.probe.logins.load(Ordering::Relaxed), 1);
    e.update_agent_position(A, -1.0, 2.5).await?;
    let mut agent = e.get_agent(A).await?;
    assert_eq!((agent.canvas_x, agent.canvas_y), (-1.0, 2.5));
    agent.name = "new".into();
    e.update_agent(&agent).await?;
    e.rename_chat(mesh.chat, "renamed").await?;
    assert_eq!(e.get_chat(mesh.chat).await?.title, "renamed");
    let mut project = e.get_workspace(mesh.project).await?;
    project.name = "updated".into();
    e.update_workspace(&project).await?;
    assert_eq!(e.get_workspace(mesh.project).await?, project);
    e.delete_chat(mesh.chat).await?;
    e.delete_agent(A).await?;
    assert!(e.get_agent(A).await.is_err());
    Ok(())
}

#[test]
fn real_registry_resolves_only_supported_pairs_without_network_io() -> AppResult<()> {
    let registry = ProviderRegistry::new(std::env::temp_dir())
        .with_secret_store(std::sync::Arc::new(storage::InMemorySecretStore::default()));
    let ws = WorkspaceId(uuid::Uuid::nil());
    for kind in [
        ProviderKind::ChatGpt,
        ProviderKind::Gemini,
        ProviderKind::ClaudeDesktop,
    ] {
        let config = agent(B, ws, kind);
        let provider = registry.resolve(&config)?;
        assert_eq!(provider.provider_kind(), kind);
        assert_eq!(provider.auth_channel(), config.auth_mode.channel());
    }
    let mut config = agent(B, ws, ProviderKind::ChatGpt);
    for legacy in [
        ProviderKind::Gemini,
        ProviderKind::ClaudeDesktop,
        ProviderKind::Antigravity,
    ] {
        config.provider_kind = legacy;
        assert!(registry.resolve(&config).is_err());
    }
    config.provider_kind = ProviderKind::ChatGpt;
    config.auth_mode = AuthMode::WebSubscription {
        profile_name: "work".into(),
        session: SessionState::Ready,
    };
    assert_eq!(
        registry.resolve(&config)?.auth_channel(),
        AuthChannel::WebSubscription
    );
    config.provider_kind = ProviderKind::ClaudeDesktop;
    assert_eq!(
        registry.resolve(&config)?.provider_kind(),
        ProviderKind::ClaudeDesktop
    );
    config.provider_kind = ProviderKind::Antigravity;
    assert!(registry.resolve(&config).is_err());
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    config.auth_mode = AuthMode::LocalDesktop {
        endpoint: Some(format!("http://{}", listener.local_addr()?)),
        session: SessionState::Ready,
    };
    assert_eq!(
        registry.resolve(&config)?.auth_channel(),
        AuthChannel::LocalDesktop
    );
    config.provider_kind = ProviderKind::ClaudeDesktop;
    assert_eq!(
        registry.resolve(&config)?.auth_channel(),
        AuthChannel::LocalDesktop
    );
    config.node_target = NodeTarget::Remote {
        node_id: NodeId(uuid::Uuid::nil()),
    };
    assert!(registry.resolve(&config).is_err());
    Ok(())
}

#[tokio::test]
async fn subscription_login_switches_legacy_agents_and_disconnect_blocks_delivery() -> AppResult<()>
{
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    for kind in [ProviderKind::Gemini, ProviderKind::ClaudeDesktop] {
        let id = AgentId(uuid::Uuid::now_v7());
        let mut legacy = agent(id, mesh.project, ProviderKind::ChatGpt);
        legacy.provider_kind = kind;
        e.create_agent(&legacy).await?;
        let chat = e.create_chat(id, "Upgrade").await?;
        e.open_login_browser(id).await?;
        let connected = e.get_agent(id).await?;
        assert!(matches!(
            connected.auth_mode,
            AuthMode::Subscription {
                session: SessionState::Ready
            }
        ));
        assert!(connected.selected_model.is_none());
        assert_eq!(
            e.refresh_models(id).await?[0].auth_channel,
            AuthChannel::Subscription
        );
        e.logout_agent(id).await?;
        assert_eq!(
            e.agent_health(id).await?,
            ProviderHealth::AwaitingManualLogin
        );
        assert!(matches!(
            e.send_user_message(chat.id, "blocked").await,
            Err(AppError::Auth(_))
        ));
        assert!(e.list_messages(chat.id).await?.is_empty());
        e.open_login_browser(id).await?;
        e.send_user_message(chat.id, "connected").await?;
        e.wait_idle().await;
        assert_eq!(e.list_messages(chat.id).await?.len(), 2);
    }
    Ok(())
}

#[tokio::test]
async fn oauth_models_and_history_are_account_and_chat_scoped() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let second = AgentId(uuid::Uuid::now_v7());
    e.create_agent(&agent(second, mesh.project, ProviderKind::ChatGpt))
        .await?;
    e.create_agent(&agent(
        AgentId(uuid::Uuid::now_v7()),
        mesh.project,
        ProviderKind::Gemini,
    ))
    .await?;
    e.refresh_models(B).await?;
    assert_eq!(e.load_cached_models(B).await?.len(), 1);
    assert!(e.load_cached_models(second).await?.is_empty());
    let chat = e.create_chat(B, "OAuth").await?;
    let other = e.create_chat(B, "Separate").await?;
    for (id, prompt) in [
        (chat.id, "first"),
        (other.id, "unrelated"),
        (chat.id, "next"),
    ] {
        e.send_user_message(id, prompt).await?;
        mesh.idle().await?;
    }
    let calls = mesh.probe.calls.lock().await;
    assert!(calls[1].history.is_empty());
    assert_eq!(
        calls[2].history,
        vec![("first".into(), "ChatGpt(first)".into())]
    );
    Ok(())
}

#[tokio::test]
async fn import_selection_is_atomic_idempotent_and_resumes_in_a_new_session() -> AppResult<()> {
    use storage::history::{Archive, Source};
    let mesh = Mesh::new().await?;
    let engine = &mesh.engine;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("conversations.json");
    std::fs::write(
        &path,
        r#"[{"uuid":"old","name":"Ignore","chat_messages":[{"sender":"human","text":"Other"}]},
        {"uuid":"picked","name":"Selected","chat_messages":[{"sender":"human","text":"Remember"},{"sender":"assistant","text":"Yes"},{"sender":"human","text":"Also this"}]}]"#,
    )?;
    let archive = Archive::from_files(Source::Claude, vec![path.clone()]).await?;
    engine.create_edge(C, A, AUTO, None).await?;
    assert!(engine.import_chats(B, &archive, &[1]).await.is_err());
    assert!(engine.import_chats(C, &archive, &[1, 3]).await.is_err());
    assert!(engine.list_chats(C).await?.is_empty());
    let chat = engine.import_chats(C, &archive, &[1, 1]).await?.opened;
    assert_eq!(engine.list_chats(C).await?.len(), 1);
    let copy = engine.get_chat(chat).await?;
    assert!(copy.external_thread_id.is_none());
    assert_eq!(copy.title, "Selected");
    assert_eq!(engine.list_messages(chat).await?.len(), 3);
    assert!(mesh.probe.calls.lock().await.is_empty());
    engine.send_user_message(chat, "continue").await?;
    mesh.idle().await?;
    let binding = engine.get_chat(chat).await?.external_thread_id;
    assert!(binding.is_some());
    let again = engine.import_chats(C, &archive, &[1]).await?;
    assert_eq!(again.opened, chat);
    assert_eq!(again.existing, 1);
    assert_eq!(engine.list_messages(chat).await?.len(), 5);
    engine.send_user_message(chat, "second").await?;
    mesh.idle().await?;
    {
        let calls = mesh.probe.calls.lock().await;
        let calls: Vec<_> = calls.iter().filter(|c| c.agent == C).collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            calls[0].history,
            vec![
                ("Remember".into(), "Yes".into()),
                ("Also this".into(), String::new())
            ]
        );
        assert!(calls[0].thread.is_none());
        assert_eq!(calls[1].thread, binding);
        assert!(calls[1].history.is_empty());
    }
    std::fs::write(
        &path,
        r#"[{"id":"gpt","title":"Test","current_node":"b","mapping":{"a":{"message":{"author":{"role":"user"},"content":{"parts":["Previous"]}}},"b":{"parent":"a","message":{"author":{"role":"assistant"},"content":{"parts":["Answer"]}}}}}]"#,
    )?;
    let gpt = Archive::from_files(Source::ChatGpt, vec![path]).await?;
    let id = engine.import_chats(B, &gpt, &[0]).await?.opened;
    for prompt in ["continue", "again"] {
        engine.send_user_message(id, prompt).await?;
        mesh.idle().await?;
    }
    let calls = mesh.probe.calls.lock().await;
    let history: Vec<_> = calls
        .iter()
        .filter(|c| c.agent == B)
        .map(|c| &c.history)
        .collect();
    assert_eq!(history[0], &[("Previous".to_owned(), "Answer".to_owned())]);
    assert_eq!(history[1].len(), 2);
    Ok(())
}

#[tokio::test]
async fn selected_model_belongs_to_one_thread_and_survives_binding() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let first = e.create_chat(B, "First").await?.id;
    let second = e.create_chat(B, "Second").await?.id;
    for (id, model) in [(first, "fast"), (second, "deep")] {
        e.change_chat(id, ChatChange::Model(Some(ModelId(model.into()))))
            .await?;
    }
    e.change_chat(first, ChatChange::Pin(true)).await?;
    e.change_chat(first, ChatChange::Group(ChatGroup::Project(mesh.other)))
        .await?;
    for (id, model) in [(first, "fast"), (second, "deep"), (first, "fast")] {
        e.send_user_message(id, "test").await?;
        mesh.idle().await?;
        let selected = Some(ModelId(model.into()));
        let calls = mesh.probe.calls.lock().await;
        assert_eq!(calls.last().and_then(|c| c.model.clone()), selected);
        assert_eq!(
            e.list_messages(id)
                .await?
                .last()
                .and_then(|m| m.model_used.clone()),
            selected
        );
    }
    e.rename_chat(first, "Renamed").await?;
    let directory = e.chat_directory().await?;
    let (chat, prefs) = directory
        .iter()
        .find(|(c, _)| c.id == first)
        .ok_or_else(|| AppError::NotFound("directory".into()))?;
    assert_eq!(chat.agent_id, B);
    assert!(chat.external_thread_id.is_some() && prefs.pinned);
    assert_eq!(prefs.group, ChatGroup::Project(mesh.other));
    e.delete_workspace(mesh.other).await?;
    let (_, prefs) = e
        .chat_directory()
        .await?
        .into_iter()
        .find(|(c, _)| c.id == first)
        .ok_or_else(|| AppError::NotFound("directory".into()))?;
    assert_eq!(prefs.group, ChatGroup::Automatic);
    assert_eq!(prefs.model, Some(ModelId("fast".into())));
    Ok(())
}

#[tokio::test]
async fn composer_handoff_preserves_lineage_and_rejects_cycles() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let source = mesh.send("draft").await?;
    let target = e
        .handoff(mesh.chat, C, None, "translate", vec![], None)
        .await?;
    mesh.idle().await?;
    let graph = e.graph_snapshot(GraphScope::AllProjects).await?;
    let [edge] = graph.edges.as_slice() else {
        return Err(AppError::NotFound("manual edge".into()));
    };
    assert_eq!(edge.workspace_id, None);
    assert_eq!(edge.mode, EdgeMode::Manual);
    let delivered = e.list_messages(target).await?;
    assert_eq!(
        delivered[0].origin,
        MessageOrigin::Forwarded {
            source_message_id: source,
            source_edge_id: edge.id
        }
    );
    assert!(delivered[0].content.contains("Antigravity(draft)"));
    assert!(delivered[0].content.ends_with("translate"));
    assert_eq!(e.message_links(mesh.chat).await?[0].target_chat, target);
    assert!(e
        .handoff(mesh.chat, C, None, "translate", vec![], None)
        .await
        .is_err());
    assert!(matches!(
        e.handoff(target, A, None, "return", vec![], None).await,
        Err(AppError::Graph(_))
    ));
    assert_eq!(e.list_messages(target).await?.len(), 2);
    let gate = e.create_edge(A, B, EdgeMode::RequireApproval, None).await?;
    let next = mesh.send("follow-up").await?;
    assert!(e
        .handoff(mesh.chat, B, None, "review", vec![], None)
        .await
        .is_err());
    e.handoff(mesh.chat, B, None, "review", vec![], Some((next, gate.id)))
        .await?;
    mesh.idle().await?;
    assert!(e.list_pending_approvals().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn fork_preserves_prefix_and_starts_a_separate_provider_thread() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let cut = mesh.send("first").await?;
    mesh.send("later").await?;
    let original = e.list_messages(mesh.chat).await?;
    let branch = e.fork_chat(mesh.chat, cut).await?;
    assert_eq!(branch.agent_id, A);
    assert!(branch.external_thread_id.is_none());
    let copied = e.list_messages(branch.id).await?;
    assert_eq!(copied.len(), 2);
    for (a, b) in copied.iter().zip(&original) {
        assert_ne!(a.id, b.id);
        assert_eq!(a.role, b.role);
        assert_eq!(a.content, b.content);
        assert_eq!(a.model_used, b.model_used);
    }
    assert!(e.fork_chat(branch.id, cut).await.is_err());
    let single = e.fork_chat(mesh.chat, original[0].id).await?;
    assert_eq!(e.list_messages(single.id).await?.len(), 1);
    e.send_user_message(branch.id, "continue").await?;
    mesh.idle().await?;
    let calls = mesh.probe.calls.lock().await;
    let last = calls
        .last()
        .ok_or_else(|| AppError::NotFound("fork request".into()))?;
    assert!(last.thread.is_none());
    assert_eq!(
        last.history,
        vec![("first".into(), "Antigravity(first)".into())]
    );
    assert_eq!(e.list_messages(mesh.chat).await?, original);
    Ok(())
}

#[tokio::test]
async fn global_instructions_precede_agent_prompt_for_direct_and_forwarded_requests(
) -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let settings = AppSettings {
        global_instructions: "Use metric units.".into(),
        ..Default::default()
    };
    e.save_settings(&settings).await?;
    e.create_edge(A, B, AUTO, None).await?;
    mesh.send("Plan").await?;
    e.wait_idle().await;
    e.save_settings(&AppSettings::default()).await?;
    mesh.send("Again").await?;
    e.wait_idle().await;
    let calls = mesh.probe.calls.lock().await;
    assert_eq!(calls.len(), 4);
    for call in &calls[..2] {
        assert_eq!(
            call.system.as_deref(),
            Some("Use metric units.\n\ninstruction")
        );
    }
    assert_eq!(calls[2].system.as_deref(), Some("instruction"));
    assert_eq!(e.get_agent(A).await?.system_prompt, "instruction");
    Ok(())
}
#[tokio::test]
async fn plugin_permissions_skills_and_cancellation() -> AppResult<()> {
    use axum::{extract::State, routing::post, Json, Router};
    use orchestrator::PluginChange as Change;
    use serde_json::{json, Value};
    use std::sync::{atomic::AtomicUsize, Arc};
    use uuid::Uuid;
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    let count = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/",
            post(
                |State(count): State<Arc<AtomicUsize>>, Json(v): Json<Value>| async move {
                    let result = match v["method"].as_str() {
                        Some("initialize") => json!({"protocolVersion":"2025-06-18"}),
                        Some("tools/list") => {
                            json!({"tools":[{"name":"blocked","inputSchema":{"type":"object"}},{"name":"lookup","inputSchema":{"type":"object"}}]})
                        }
                        Some("tools/call") => {
                            count.fetch_add(1, Ordering::SeqCst);
                            json!({"content":[{"type":"text","text":"🦀".repeat(4096)}],"structuredContent":{"end":"tail"}})
                        }
                        _ => json!({}),
                    };
                    Json(json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
                },
            ),
        )
        .with_state(count.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let server_id = McpServerId(Uuid::now_v7());
    let skill_id = SkillId(Uuid::now_v7());
    e.change_plugin(Change::Server(McpServerConfig {
        id: server_id,
        name: "docs".into(),
        description: String::new(),
        transport: McpTransport::Http {
            url,
            auth_secret_key: None,
        },
    }))
    .await?;
    e.change_plugin(Change::Skill(SkillRecord {
        id: skill_id,
        name: "Review".into(),
        body: "Read examples".into(),
        source: "local".into(),
        description: String::new(),
    }))
    .await?;
    let skill = |model| {
        Change::SkillBind(AgentSkillBinding {
            agent_id: A,
            skill_id,
            model,
        })
    };
    e.change_plugin(skill(None)).await?;
    let bind = |policy, model| {
        Change::Bind(AgentMcpBinding {
            allowed_tools: Some(vec!["lookup".into()]),
            agent_id: A,
            server_id,
            model,
            policy,
        })
    };
    e.change_plugin(bind(McpApprovalPolicy::Auto, None)).await?;
    let early = SkillId(Uuid::from_u128(1));
    e.change_plugin(Change::Skill(SkillRecord {
        id: early,
        name: "Zulu".into(),
        body: "First rule".into(),
        description: String::new(),
        source: "local".into(),
    }))
    .await?;
    e.change_plugin(Change::SkillBind(AgentSkillBinding {
        agent_id: A,
        skill_id: early,
        model: None,
    }))
    .await?;
    e.save_settings(&AppSettings {
        global_instructions: "Global".into(),
        ..Default::default()
    })
    .await?;
    let before = e.estimate_context(mesh.chat, "").await?;
    assert!(before.skills_tokens > 0 && before.mcp_tokens == 0);
    mesh.send("auto").await?;
    {
        let calls = mesh.probe.calls.lock().await;
        let s = calls[0].system.as_deref().unwrap_or_default();
        assert!(s.starts_with("Global") && s.ends_with("instruction"));
        assert!(s.contains("First rule") && s.find("First rule") < s.find("Read examples"));
        let outputs = mesh.probe.tool_outputs.lock().await;
        let preview = outputs[0]["content"][0]["text"]
            .as_str()
            .unwrap_or_default();
        assert!(
            preview.len() < 12 * 1024
                && preview.contains("[Truncated: full tool output (17 KiB) saved to Artifacts]")
        );
        assert!(preview.contains("tail"));
    }
    let saved = e.tool_artifacts(mesh.chat).await?;
    assert_eq!(saved.len(), 1);
    let full = e.tool_output(mesh.chat, saved[0].call_id).await?;
    let parsed: Value =
        serde_json::from_str(&full).map_err(|_| AppError::Storage("artifact".into()))?;
    assert_eq!(parsed["content"][0]["text"], "🦀".repeat(4096));
    assert_eq!(parsed["structuredContent"]["end"], "tail");
    assert!(e.estimate_context(mesh.chat, "").await?.mcp_tokens > 0);
    e.change_plugin(Change::Bind(AgentMcpBinding {
        agent_id: A,
        server_id,
        model: None,
        policy: McpApprovalPolicy::Auto,
        allowed_tools: Some(vec![]),
    }))
    .await?;
    assert_eq!(e.estimate_context(mesh.chat, "").await?.mcp_tokens, 0);
    mesh.send("no tools").await?;
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(mesh.probe.calls.lock().await[0]
        .system
        .as_ref()
        .is_some_and(|s| s.contains("Read examples")));
    e.change_plugin(bind(McpApprovalPolicy::AskInInbox, None))
        .await?;
    for decision in [Some(true), Some(false), None] {
        let mut rx = e.subscribe();
        e.send_user_message(mesh.chat, "ask").await?;
        let call = tokio::time::timeout(LIMIT, async {
            loop {
                if let Ok(Event::ToolApprovalRequested { call }) = rx.recv().await {
                    break call;
                }
            }
        })
        .await
        .map_err(|_| AppError::Validation("missing approval".into()))?;
        assert_eq!(call.label, "docs.lookup");
        assert_eq!(call.fields, ["query"]);
        assert_eq!(e.mcp().pending().len(), 1);
        if let Some(allow) = decision {
            e.mcp().decide(call.id, allow)?;
            assert!(e.mcp().decide(call.id, true).is_err())
        } else {
            e.cancel_run(mesh.chat).await?;
        }
        mesh.idle().await?;
        assert!(e.mcp().pending().is_empty());
    }
    let other = Some(ModelId("other".into()));
    e.change_plugin(skill(other.clone())).await?;
    e.change_plugin(bind(McpApprovalPolicy::Auto, other))
        .await?;
    mesh.send("isolated").await?;
    assert!(!mesh
        .probe
        .calls
        .lock()
        .await
        .last()
        .and_then(|c| c.system.as_ref())
        .is_some_and(|s| s.contains("Read examples")));
    assert_eq!(count.load(Ordering::SeqCst), 2);
    Ok(())
}
#[tokio::test]
async fn changed_mcp_endpoint_does_not_reuse_auth_or_bindings() -> AppResult<()> {
    use orchestrator::PluginChange as Change;
    let mesh = Mesh::new().await?;
    let id = McpServerId(A.0);
    let key = format!("mcp_{id}_bearer");
    let mut cfg = McpServerConfig {
        id,
        name: "docs".into(),
        description: String::new(),
        transport: McpTransport::Http {
            url: "https://example.org/mcp".into(),
            auth_secret_key: Some(key.clone()),
        },
    };
    let e = &mesh.engine;
    e.change_plugin(Change::Server(cfg.clone())).await?;
    e.mcp()
        .save_secret(&cfg, key.clone(), uuid::Uuid::now_v7().to_string())
        .await?;
    e.change_plugin(Change::Bind(AgentMcpBinding {
        allowed_tools: None,
        agent_id: A,
        server_id: id,
        policy: McpApprovalPolicy::Auto,
        model: None,
    }))
    .await?;
    assert!(e.plugins().await?.configured.contains(&key));
    if let McpTransport::Http { url, .. } = &mut cfg.transport {
        *url = "https://example.com/mcp".into();
    }
    e.change_plugin(Change::Server(cfg)).await?;
    let cat = e.plugins().await?;
    assert!(!cat.configured.contains(&key) && cat.bindings.is_empty());
    Ok(())
}
#[tokio::test]
async fn api_credentials_follow_only_the_original_destination() -> AppResult<()> {
    use std::sync::Arc;
    use storage::{InMemorySecretStore, SecretStore, SqliteRepository};
    use uuid::Uuid;
    let store = Arc::new(InMemorySecretStore::default());
    let registry = ProviderRegistry::new(std::env::temp_dir()).with_secret_store(store.clone());
    let e = orchestrator::MeshOrchestrator::new(
        Arc::new(SqliteRepository::connect_and_migrate("sqlite::memory:").await?),
        Arc::new(registry),
    );
    let mut cfg = ApiServiceConfig {
        id: ApiServiceId(Uuid::now_v7()),
        name: "Office".into(),
        vendor: ApiVendor::Gemini,
        base_url: None,
        created_at: 2,
    };
    let key = Uuid::now_v7().to_string();
    e.save_api_service(&cfg).await?;
    assert!(!e.list_api_services().await?[0].configured);
    e.save_api_service_key(cfg.id, &key).await?;
    cfg.name = "Home".into();
    e.save_api_service(&cfg).await?;
    assert!(e.list_api_services().await?[0].configured);
    let ws = e.create_workspace("project").await?.id;
    let mut a = agent(A, ws, ProviderKind::Gemini);
    a.auth_mode = AuthMode::ApiKey {
        secret_key_name: cfg.secret_key(),
    };
    e.create_agent(&a).await?;
    let chat = e.create_chat(A, "Chat").await?;
    let old = cfg.clone();
    cfg.base_url = Some("http://localhost:1".into());
    e.save_api_service(&cfg).await?;
    assert!(matches!(
        store.get_secret(&cfg.secret_key()),
        Err(AppError::NotFound(_))
    ));
    assert!(e.set_api_key(&old, &key).await.is_err());
    assert!(matches!(
        e.send_user_message(chat.id, "no fallback").await,
        Err(AppError::Auth(_))
    ));
    assert!(e.list_messages(chat.id).await?.is_empty());
    assert_eq!(e.get_agent(A).await?.auth_mode, a.auth_mode);
    e.save_api_service_key(cfg.id, &key).await?;
    cfg.vendor = ApiVendor::Anthropic;
    e.save_api_service(&cfg).await?;
    assert!(!e.list_api_services().await?[0].configured);
    e.save_api_service_key(cfg.id, &key).await?;
    assert!(matches!(
        e.refresh_models(A).await,
        Err(AppError::Validation(_))
    ));
    e.delete_api_service(cfg.id).await?;
    assert!(e.list_api_services().await?.is_empty());
    assert!(matches!(
        store.get_secret(&cfg.secret_key()),
        Err(AppError::NotFound(_))
    ));
    assert!(matches!(
        e.refresh_models(A).await,
        Err(AppError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn api_graph_history_skills_inbox_and_interrupted_reply() -> AppResult<()> {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use orchestrator::PluginChange as Change;
    use serde_json::{json, Value};
    use uuid::Uuid;
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}", listener.local_addr()?);
    let router=Router::new()
      .route("/v1/models",get(||async{Json(json!({"data":[{"id":"selected"}]}))}))
      .route("/mcp",post(|Json(v):Json<Value>|async move{
          let result=match v["method"].as_str(){
              Some("initialize")=>json!({"protocolVersion":"2025-06-18"}),
              Some("tools/list")=>json!({"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}),
              Some("tools/call")=>json!({"content":[{"type":"text","text":"verified-result"}]}),
              _=>json!({})
          };
          Json(json!({"jsonrpc":"2.0","id":v["id"],"result":result}))
      }))
      .route("/v1/responses",post(|Json(v):Json<Value>|async move{
          assert_eq!(v["instructions"],"Global\n\n## Review\nFollow skill\n\ninstruction");
          assert_eq!(v["tools"][0]["name"],"mesh_0_lookup");
          let input=v["input"].to_string();
          let current=v["input"].as_array().and_then(|items|items.iter().rev().find(|item|item["role"]=="user")).map(|item|item["content"].to_string()).ok_or("missing user message");
          if input.contains("file.txt") || input.contains("break stream"){
              assert!(!input.contains("northern station"),"retrieved data leaked into replayed history");
          }else{
              assert!(current.is_ok_and(|s|s.contains("[Atlas · reference.md #1]") && s.contains("northern station")));
          }
          if input.contains("break stream"){
              assert!(input.contains("file.txt") && input.contains("earlier document") && input.contains("verified answer"));
              return format!("data: {}\n\n",json!({"type":"response.output_text.delta","delta":"incomplete"}))
          }
          let mut event=if input.contains("verified-result"){
              json!({"type":"response.completed","response":{"output":[{"content":[{"type":"output_text","text":"verified answer"}]}]}})
          }else{
              json!({"type":"response.completed","response":{"output":[{"type":"function_call","name":"mesh_0_lookup","call_id":"1","arguments":"{}"}]}})
          };
          event["response"]["usage"]=json!({"input_tokens":125,"output_tokens":15});
          format!("data: {event}\n\n")
      }));
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let service = ApiServiceConfig {
        id: ApiServiceId(Uuid::now_v7()),
        name: "Test".into(),
        vendor: ApiVendor::OpenAi,
        base_url: Some(url.clone()),
        created_at: 1,
    };
    e.save_api_service(&service).await?;
    e.save_api_service_key(service.id, &Uuid::now_v7().to_string())
        .await?;
    let models = e.test_api_service(service.id).await?;
    assert_eq!(models.len(), 1);
    let mut a = agent(B, mesh.project, ProviderKind::ChatGpt);
    assert!(e.load_cached_models(B).await?.is_empty());
    a.auth_mode = AuthMode::ApiKey {
        secret_key_name: service.secret_key(),
    };
    e.update_agent(&a).await?;
    assert_eq!(e.load_cached_models(B).await?, models);
    let mut settings = e.load_settings().await?;
    settings.global_instructions = "Global".into();
    e.save_settings(&settings).await?;
    let server_id = McpServerId(Uuid::now_v7());
    let skill_id = SkillId(Uuid::now_v7());
    for change in [
        Change::Server(McpServerConfig {
            id: server_id,
            name: "docs".into(),
            description: String::new(),
            transport: McpTransport::Http {
                url: format!("{url}/mcp"),
                auth_secret_key: None,
            },
        }),
        Change::Skill(SkillRecord {
            id: skill_id,
            name: "Review".into(),
            body: "Follow skill".into(),
            source: "local".into(),
            description: String::new(),
        }),
        Change::Bind(AgentMcpBinding {
            allowed_tools: None,
            agent_id: B,
            server_id,
            policy: McpApprovalPolicy::AskInInbox,
            model: None,
        }),
        Change::SkillBind(AgentSkillBinding {
            agent_id: B,
            skill_id,
            model: a.selected_model.clone(),
        }),
    ] {
        e.change_plugin(change).await?;
    }
    e.create_edge(A, B, AUTO, None).await?;
    e.create_edge(B, C, AUTO, None).await?;
    let mut events = e.subscribe();
    let kb = reference_base(&mesh).await?;
    e.link_knowledge_agent(KnowledgeAgentLink {
        collection_id: kb.id,
        agent_id: B,
        top_k: 3,
    })
    .await?;
    e.send_user_message(mesh.chat, "route").await?;
    tokio::time::timeout(LIMIT, async {
        while let Ok(event) = events.recv().await {
            if let Event::ToolApprovalRequested { call } = event {
                assert_eq!(call.agent, B);
                e.mcp().decide(call.id, true)?;
                return Ok(());
            }
        }
        Err(AppError::Cancelled)
    })
    .await
    .map_err(|_| AppError::Validation("missing approval".into()))??;
    mesh.idle().await?;
    assert!(mesh
        .probe
        .calls
        .lock()
        .await
        .iter()
        .any(|call| call.agent == C && call.prompt.contains("verified answer")));
    let chat = e.list_chats(B).await?[0].id;
    e.change_plugin(Change::Bind(AgentMcpBinding {
        allowed_tools: None,
        agent_id: B,
        server_id,
        policy: McpApprovalPolicy::Auto,
        model: None,
    }))
    .await?;
    e.send_with_attachments(
        chat,
        "read",
        vec![Attachment {
            preview: AttachmentPreview {
                name: "file.txt".into(),
                size: 16,
                thumbnail: None,
            },
            body: AttachmentBody::Text("earlier document".into()),
        }],
    )
    .await?;
    mesh.idle().await?;
    let before = e.list_messages(chat).await?;
    assert_eq!(before.len(), 4);
    let receipts = e.chat_usage(chat).await?;
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[&before[1].id].total_tokens(), 280);
    let fork = e.fork_chat(chat, before[1].id).await?;
    assert!(e.chat_usage(fork.id).await?.is_empty());
    e.send_user_message(chat, "break stream").await?;
    mesh.idle().await?;
    let after = e.list_messages(chat).await?;
    assert_eq!(after.len(), 5);
    assert_eq!(after[4].role, MessageRole::User);
    let stats = e.api_spending().await?[&service.id];
    assert_eq!(stats.replies, 2);
    assert_eq!(stats.usage.total_tokens(), 560);
    assert_eq!(stats.usage.priced, 0);
    assert!(e.chat_usage(mesh.chat).await?.is_empty());
    assert!(e.get_chat(chat).await?.external_thread_id.is_none());
    task.abort();
    Ok(())
}

async fn reference_base(mesh: &Mesh) -> AppResult<KnowledgeCollection> {
    let e = &mesh.engine;
    let kb = KnowledgeCollection {
        id: KnowledgeBaseId(uuid::Uuid::now_v7()),
        workspace_id: Some(mesh.project),
        name: "Atlas".into(),
        description: String::new(),
        embedding: EmbeddingBackend::LocalOffline,
        canvas_x: -310.,
        canvas_y: 0.,
        created_at: 1,
    };
    e.save_knowledge_base(&kb).await?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reference.md");
    std::fs::write(&path, "route to northern station")?;
    assert!(
        e.ingest_knowledge_file(kb.id, &path, Default::default())
            .await?
    );
    assert!(
        !e.ingest_knowledge_file(kb.id, &path, Default::default())
            .await?
    );
    Ok(kb)
}
#[tokio::test]
async fn knowledge_local_subscription_graph_and_chat_index() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let kb = reference_base(&mesh).await?;
    let global = KnowledgeCollection {
        id: KnowledgeBaseId(uuid::Uuid::now_v7()),
        workspace_id: None,
        name: "Shared".into(),
        ..kb.clone()
    };
    e.save_knowledge_base(&global).await?;
    for agent_id in [A, C] {
        e.link_knowledge_agent(KnowledgeAgentLink {
            collection_id: kb.id,
            agent_id,
            top_k: 1,
        })
        .await?;
    }
    e.update_kb_position(kb.id, -250., 100.).await?;
    let snap = e.graph_snapshot(GraphScope::AllProjects).await?;
    assert_eq!(snap.kb_agent_links.len(), 2);
    assert_eq!(snap.kb_counts[&kb.id], 1);
    assert_eq!(snap.knowledge_bases[0].canvas_y, 100.);
    let one = e.graph_snapshot(GraphScope::Project(mesh.project)).await?;
    assert_eq!(one.kb_agent_links.len(), 1);
    let two = e.graph_snapshot(GraphScope::Project(mesh.other)).await?;
    assert_eq!(two.knowledge_bases, vec![global.clone()]);
    assert!(two.kb_agent_links.is_empty());
    e.reindex_knowledge_base(kb.id, Default::default()).await?;
    let msg = mesh.send("route").await?;
    assert!(
        e.ingest_chat_message(global.id, msg, Default::default())
            .await?
    );
    assert!(
        !e.ingest_chat_message(global.id, msg, Default::default())
            .await?
    );
    let chat = e.create_chat(C, "Remote").await?;
    e.send_user_message(chat.id, "route").await?;
    mesh.idle().await?;
    let calls = mesh.probe.calls.lock().await;
    assert_eq!(calls.len(), 2);
    assert!(calls
        .iter()
        .all(|call| call.prompt.contains("[Atlas · reference.md #1]")
            && call.prompt.ends_with("route")
            && call.system.as_deref() == Some("instruction")));
    drop(calls);
    assert_eq!(e.list_messages(chat.id).await?[0].content, "route");
    e.unlink_knowledge_agent(kb.id, C).await?;
    e.delete_knowledge_base(kb.id).await?;
    assert!(e
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .kb_agent_links
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn knowledge_profile_switch_is_atomic_and_preserves_credentials() -> AppResult<()> {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut kb = reference_base(&mesh).await?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let service = ApiServiceConfig {
        id: ApiServiceId(uuid::Uuid::now_v7()),
        name: "Embedding profile".into(),
        vendor: ApiVendor::OpenAi,
        base_url: Some(format!("http://{}", listener.local_addr()?)),
        created_at: 1,
    };
    let router = Router::new().route(
        "/v1/embeddings",
        post(|Json(body): Json<Value>| async move {
            let vector = if body["model"] == "broken" {
                [0, 0]
            } else {
                [1, 2]
            };
            Json(json!({"data":[{"index":0,"embedding":vector}]}))
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    e.save_api_service(&service).await?;
    e.save_api_service_key(service.id, &uuid::Uuid::now_v7().to_string())
        .await?;
    let backend = |name: &str| EmbeddingBackend::ApiService {
        service_id: service.id,
        model: ModelId(name.into()),
    };
    kb.embedding = backend("working");
    e.save_knowledge_base(&kb).await?;
    kb.embedding = backend("broken");
    assert!(e.save_knowledge_base(&kb).await.is_err());
    assert_eq!(
        e.list_knowledge_bases().await?[0].embedding,
        backend("working")
    );
    assert!(e.delete_api_service(service.id).await.is_err());
    assert_eq!(
        e.search_knowledge(kb.id, "unrelated", 1, Default::default())
            .await?
            .len(),
        1
    );
    kb.embedding = EmbeddingBackend::LocalOffline;
    e.save_knowledge_base(&kb).await?;
    e.delete_api_service(service.id).await?;
    server.abort();
    Ok(())
}

#[tokio::test]
async fn manual_and_rolling_compaction_preserve_rows_and_only_replay_the_suffix() -> AppResult<()> {
    use providers::{CancellationToken, ReplyStage};
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let id = e.create_chat(B, "brief").await?.id;
    let mut settings = e.load_settings().await?;
    settings.compaction = CompactionSettings {
        auto_compact_threshold: None,
        keep_recent_turns: 2,
    };
    e.save_settings(&settings).await?;
    for i in 0..6 {
        e.send_user_message(id, &format!("turn {i} {}", "example ".repeat(40)))
            .await?;
        mesh.idle().await?;
    }
    let originals = e.list_messages(id).await?;
    assert_eq!(originals.len(), 12);
    let before = e.estimate_context(id, "тест").await?;
    assert_eq!(before.prompt_tokens, 2);
    assert_eq!(before.system_tokens, estimated_tokens("instruction"));
    assert_eq!(
        before.history_tokens,
        originals
            .iter()
            .map(|m| estimated_tokens(&m.content))
            .sum::<u32>()
    );
    assert_eq!(
        before.total(),
        before.system_tokens + before.history_tokens + 2
    );
    assert_eq!(mesh.probe.calls.lock().await.len(), 6);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        e.compact_chat(id, token).await,
        Err(AppError::Cancelled)
    ));
    let mut rx = e.subscribe();
    let s = e.compact_chat(id, CancellationToken::new()).await?;
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::RunProgress {
            stage: ReplyStage::Compacting,
            ..
        })
    ));
    assert!(matches!(rx.try_recv(),Ok(Event::ChatCompacted{chat_id}) if chat_id==id));
    assert_eq!(s.through_message_id, originals[7].id);
    assert!(e.list_messages(id).await? == originals);
    let after = e.estimate_context(id, "тест").await?;
    assert_eq!(
        after.history_tokens,
        originals[8..]
            .iter()
            .map(|m| estimated_tokens(&m.content))
            .sum::<u32>()
    );
    assert_eq!(
        after.summary_tokens,
        estimated_tokens(&format!(
            "## Earlier Conversation Summary\n{}",
            s.summary_text
        ))
    );
    assert!(after.total() * 2 < before.total());
    println!(
        "Synthetic context: {} -> {} estimated tokens",
        before.total(),
        after.total()
    );
    e.save_chat_summary(id, "edited").await?;
    e.send_user_message(id, "turn 6").await?;
    mesh.idle().await?;
    {
        let calls = mesh.probe.calls.lock().await;
        let h = &calls[7].history;
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].0, "## Earlier Conversation Summary\nedited");
        assert_eq!(h[1].0, originals[8].content);
        assert_eq!(h[2].1, originals[11].content);
    }
    settings.compaction.auto_compact_threshold = Some(10);
    e.save_settings(&settings).await?;
    e.send_user_message(id, "new input").await?;
    mesh.idle().await?;
    assert_eq!(
        e.chat_summary(id).await?.map(|s| s.through_message_id),
        Some(originals[9].id)
    );
    let calls = mesh.probe.calls.lock().await;
    assert!(calls[8].prompt.contains("edited") && !calls[8].prompt.contains("new input"));
    assert_eq!(calls[9].history.len(), 3);
    assert_eq!(calls[9].history[1].0, originals[10].content);
    assert_eq!(calls[9].history[2].0, "turn 6");
    drop(calls);
    e.clear_chat_summary(id).await?;
    assert!(e.chat_summary(id).await?.is_none());
    assert_eq!(e.list_messages(id).await?.len(), 16);
    Ok(())
}
#[tokio::test]
async fn offline_fallback_and_invalid_auto_summary_still_complete_the_turn() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut settings = e.load_settings().await?;
    settings.compaction = CompactionSettings {
        auto_compact_threshold: Some(1),
        keep_recent_turns: 1,
    };
    e.save_settings(&settings).await?;
    for marker in ["offline fixture", "invalid fixture"] {
        let id = e.create_chat(B, marker).await?.id;
        for q in [marker, "recent", "next"] {
            e.send_user_message(id, q).await?;
            mesh.idle().await?;
        }
        let summary = e.chat_summary(id).await?;
        if marker.starts_with("offline") {
            assert!(summary.is_some_and(
                |s| s.summary_text.contains("Open Issues") && s.summary_text.contains(marker)
            ));
        } else {
            assert!(summary.is_none());
            assert_eq!(
                mesh.probe
                    .calls
                    .lock()
                    .await
                    .last()
                    .map(|c| c.history.len()),
                Some(2)
            );
        }
        assert_eq!(e.list_messages(id).await?.len(), 6);
    }
    Ok(())
}

#[tokio::test]
async fn council_waits_combines_flushes_and_invalidates() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut target = e.get_agent(C).await?;
    target.fan_in_policy = FanInPolicy::WaitForAllUpstream;
    e.update_agent(&target).await?;
    let b = e.create_chat(B, "second").await?.id;
    let c = e.create_chat(C, "synthesis").await?.id;
    e.create_edge(A, C, AUTO, None).await?;
    let edge = e.create_edge(B, C, AUTO, None).await?;
    let mut events = e.subscribe();
    mesh.send("first").await?;
    let graph = e.graph_snapshot(GraphScope::Project(mesh.other)).await?;
    assert_eq!(
        graph.fan_in_waiting,
        [orchestrator::FanInWaiting {
            target_agent_id: C,
            received: 1,
            expected: 2
        }]
    );
    assert!(
        std::iter::from_fn(|| events.try_recv().ok()).any(|v| matches!(
            v,
            Event::FanInUpdated {
                target_agent_id: C,
                received: 1,
                expected: 2
            }
        ))
    );
    assert!(e.list_messages(c).await?.is_empty());
    e.send_user_message(b, "second").await?;
    mesh.idle().await?;
    let history = e.list_messages(c).await?;
    assert_eq!(history.len(), 2);
    let content = &history[0].content;
    assert!(
        content.starts_with("## Upstream Inputs (2/2)")
            && content.contains("### From Antigravity\nAntigravity(first)")
            && content.contains("### From ChatGpt\nChatGpt(second)")
    );
    assert_eq!(e.message_links(c).await?.len(), 2);
    assert_eq!(
        mesh.probe
            .calls
            .lock()
            .await
            .iter()
            .filter(|call| call.agent == C)
            .count(),
        1
    );
    mesh.send("partial").await?;
    assert!(e.flush_fan_in_barrier(C).await?.is_some());
    mesh.idle().await?;
    assert!(e.flush_fan_in_barrier(C).await?.is_none());
    assert!(e.list_messages(c).await?[2].content.contains("(1/2)"));
    mesh.send("stale").await?;
    e.delete_edge(edge.id).await?;
    assert!(e
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .fan_in_waiting
        .is_empty());
    mesh.send("solo").await?;
    let history = e.list_messages(c).await?;
    assert_eq!(history.len(), 6);
    assert_eq!(history[4].content, "Antigravity(solo)");
    Ok(())
}

#[tokio::test]
async fn approval_counts_once_before_and_after_synthesis() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut target = e.get_agent(C).await?;
    target.fan_in_policy = FanInPolicy::WaitForAllUpstream;
    e.update_agent(&target).await?;
    let b = e.create_chat(B, "review").await?.id;
    e.create_edge(B, C, AUTO, None).await?;
    let edge = e.create_edge(A, C, EdgeMode::RequireApproval, None).await?;
    let id = mesh.send("review").await?;
    for _ in 0..2 {
        assert!(e.approve_forwarding(id, edge.id, None).await?.is_none());
    }
    e.send_user_message(b, "another").await?;
    mesh.idle().await?;
    assert!(e.approve_forwarding(id, edge.id, None).await?.is_none());
    assert_eq!(
        mesh.probe
            .calls
            .lock()
            .await
            .iter()
            .filter(|c| c.agent == C)
            .count(),
        1
    );
    mesh.send("pending").await?;
    e.send_user_message(b, "buffered").await?;
    mesh.idle().await?;
    e.delete_agent(A).await?;
    assert!(e
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .fan_in_waiting
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn brief_extracts_sections_redacts_and_full_text_is_verbatim() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    e.create_edge_with_format(
        A,
        C,
        AUTO,
        Some("Review {{content}}".into()),
        HandoffFormat::StructuredBrief,
    )
    .await?;
    e.create_edge(A, B, AUTO, None).await?;
    let prompt=format!("Task: review\nOutput: {}\naccess_token=placeholder\nDecisions: SQLite\nConstraints: offline\nOpen Issues: tests?", "🦀".repeat(4000));
    mesh.send(&prompt).await?;
    let calls = mesh.probe.calls.lock().await;
    let forwarded = |agent| {
        calls
            .iter()
            .find(|c| c.agent == agent)
            .map(|c| c.prompt.as_str())
            .unwrap_or_default()
    };
    assert_eq!(forwarded(B), format!("Antigravity({prompt})"));
    let brief = forwarded(C);
    assert!(brief.chars().count() <= 1500 && !brief.contains("placeholder"));
    for s in [
        "Review Task:",
        "Output:",
        "Decisions: SQLite",
        "Constraints: offline",
        "Open Issues: tests?",
        "[Source: Antigravity · msg ",
    ] {
        assert!(brief.contains(s));
    }
    Ok(())
}

#[tokio::test]
async fn memory_is_bounded_shared_and_precedes_skills() -> AppResult<()> {
    use orchestrator::PluginChange;
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    let mut settings = e.load_settings().await?;
    settings.global_instructions = "Global".into();
    e.save_settings(&settings).await?;
    let skill_id = SkillId(B.0);
    e.change_plugin(PluginChange::Skill(SkillRecord {
        id: skill_id,
        name: "Review".into(),
        body: "Check".into(),
        source: "local".into(),
        description: String::new(),
    }))
    .await?;
    e.change_plugin(PluginChange::SkillBind(AgentSkillBinding {
        agent_id: A,
        skill_id,
        model: None,
    }))
    .await?;
    let id = mesh.send("SQLite").await?;
    assert!(e
        .pin_message_as_decision(mesh.other, id, MemoryKind::Decision, "Database")
        .await
        .is_err());
    let mut rx = e.subscribe();
    let entry = e
        .pin_message_as_decision(mesh.project, id, MemoryKind::Decision, "Database")
        .await?;
    assert!(
        matches!(rx.try_recv(),Ok(Event::ProjectMemoryChanged{workspace_id}) if workspace_id==mesh.project)
    );
    e.save_project_memory(&ProjectMemoryEntry {
        id: ProjectMemoryId(C.0),
        kind: MemoryKind::Pitfall,
        content: "🦀".repeat(4000),
        created_at: 0,
        ..entry.clone()
    })
    .await?;
    let b = e.create_chat(B, "shared").await?.id;
    let c = e.create_chat(C, "separate").await?.id;
    let budget = e.estimate_context(mesh.chat, "").await?;
    assert_eq!(budget.memory_tokens, 1500);
    assert_eq!(e.estimate_context(b, "").await?.memory_tokens, 1500);
    assert_eq!(e.estimate_context(c, "").await?.memory_tokens, 0);
    mesh.send("check").await?;
    let calls = mesh.probe.calls.lock().await;
    let prefix = calls[1].system.as_deref().unwrap_or_default();
    assert!(prefix.starts_with(
        "Global\n\n## Project Memory\n- [Decision] Database: Antigravity(SQLite)\n- [Pitfall]"
    ));
    assert!(prefix.ends_with("…\n\n## Review\nCheck\n\ninstruction"));
    drop(calls);
    e.delete_project_memory(entry.id).await?;
    assert_eq!(e.list_project_memory(mesh.project).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn fast_upstream_keeps_distinct_inputs_for_the_next_round() -> AppResult<()> {
    let mesh = Mesh::new().await?;
    let e = &mesh.engine;
    e.set_fan_in_policy(C, FanInPolicy::WaitForAllUpstream)
        .await?;
    let b = e.create_chat(B, "critic").await?.id;
    let c = e.create_chat(C, "synthesis").await?.id;
    e.create_edge(A, C, AUTO, None).await?;
    e.create_edge(B, C, AUTO, None).await?;
    mesh.send("A1").await?;
    mesh.send("A2").await?;
    for i in 1..=2 {
        e.send_user_message(b, &format!("B{i}")).await?;
        mesh.idle().await?;
        let messages = e.list_messages(c).await?;
        assert_eq!(messages.len(), 2 * i);
        let prompt = &messages[2 * i - 2].content;
        assert!(prompt.contains(&format!("A{i}")) && prompt.contains(&format!("B{i}")));
    }
    assert!(e
        .graph_snapshot(GraphScope::AllProjects)
        .await?
        .fan_in_waiting
        .is_empty());
    Ok(())
}

#[tokio::test]
async fn verified_retries_forward_only_one_passing_answer() -> AppResult<()> {
    for rule in [
        VerificationRule::JsonObject,
        VerificationRule::RequiredSections(vec!["Findings".into()]),
    ] {
        let m = Mesh::new().await?;
        let e = &m.engine;
        let mut a = e.get_agent(A).await?;
        a.verification_gate = Some(VerificationGateConfig {
            rule,
            max_retries: 1,
        });
        e.update_agent(&a).await?;
        e.create_edge(A, B, AUTO, None).await?;
        let mut events = e.subscribe();
        m.send("first attempt").await?;
        let calls = m.probe.calls.lock().await;
        assert_eq!(calls.iter().map(|c| c.agent).collect::<Vec<_>>(), [A, A, B]);
        assert!(
            calls[1].prompt.starts_with("Verification failed.") && calls[1].prompt.len() <= 2048
        );
        let messages = e.list_messages(m.chat).await?;
        assert_eq!(messages.len(), 2);
        assert_eq!(calls[2].prompt, messages[1].content);
        let mut checks = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Event::VerificationFinished {
                attempt, passed, ..
            } = event
            {
                checks.push((attempt, passed));
            }
        }
        assert_eq!(checks, [(0, false), (1, true)]);
    }
    Ok(())
}

#[tokio::test]
async fn failed_gate_blocks_all_outgoing_routes() -> AppResult<()> {
    let m = Mesh::new().await?;
    let e = &m.engine;
    let mut a = e.get_agent(A).await?;
    a.verification_gate = Some(VerificationGateConfig {
        rule: VerificationRule::ContainsAll(vec!["unobtainable".into()]),
        max_retries: 2,
    });
    e.update_agent(&a).await?;
    e.create_edge(A, B, AUTO, None).await?;
    e.create_edge(A, C, EdgeMode::RequireApproval, None).await?;
    m.send("try").await?;
    assert_eq!(m.probe.calls.lock().await.len(), 3);
    let graph = e.graph_snapshot(GraphScope::AllProjects).await?;
    assert!(graph.pending_approvals.is_empty());
    assert!(graph
        .nodes
        .iter()
        .any(|n| n.agent.id == A && matches!(n.state, RunState::Failed { .. })));
    assert_eq!(e.list_messages(m.chat).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn command_gate_waits_for_inbox_and_rejects_injection() -> AppResult<()> {
    let m = Mesh::new().await?;
    let e = &m.engine;
    let tmp = tempfile::tempdir_in(std::env::current_dir()?)?;
    let dir = tmp.path().display().to_string();
    let command = |program: &str, arg: &str, working_dir: &str| VerificationGateConfig {
        rule: VerificationRule::Command {
            program: program.into(),
            args: vec![arg.into()],
            working_dir: working_dir.into(),
            approval: GateApprovalPolicy::AskInInbox,
        },
        max_retries: 2,
    };
    for program in [
        "cmd.EXE", "pwsh", "bash", "sh", "x.ps1", "go.cmd", "test.bat", "env", "python3",
    ] {
        assert!(command(program, "check", &dir).validate().is_err());
    }
    for arg in [
        "a|b",
        "$(test)",
        "--token=value",
        "PATH=bad",
        "--eval",
        "x;exit",
    ] {
        assert!(command("cargo", arg, &dir).validate().is_err());
    }
    assert!(command("cargo", "check", "../").validate().is_err());
    let mut a = e.get_agent(A).await?;
    a.verification_gate = Some(command("git", "init", &dir));
    e.update_agent(&a).await?;
    let mut events = e.subscribe();
    for decision in [None, Some(false), Some(true)] {
        e.send_user_message(m.chat, "verify").await?;
        let id = tokio::time::timeout(LIMIT, async {
            loop {
                if let Event::VerificationApprovalRequested { request } =
                    events.recv().await.map_err(|_| AppError::Cancelled)?
                {
                    break Ok::<_, AppError>(request.id);
                }
            }
        })
        .await
        .map_err(|_| AppError::Cancelled)??;
        assert_eq!(
            e.graph_snapshot(GraphScope::AllProjects)
                .await?
                .verification_approvals
                .len(),
            1
        );
        assert!(!tmp.path().join(".git").exists());
        assert!(matches!(
            e.rerun_from_agent(A, Some(m.chat)).await,
            Err(AppError::Validation(_))
        ));
        if let Some(allow) = decision {
            e.decide_verification(id, allow).await?;
        } else {
            e.cancel_run(m.chat).await?;
        }
        m.idle().await?;
        assert!(e
            .graph_snapshot(GraphScope::AllProjects)
            .await?
            .verification_approvals
            .is_empty());
        assert_eq!(tmp.path().join(".git").exists(), decision == Some(true));
    }
    assert_eq!(m.probe.calls.lock().await.len(), 3);
    Ok(())
}

#[tokio::test]
async fn rerun_middle_node_reuses_input_and_files_without_upstream() -> AppResult<()> {
    let m = Mesh::new().await?;
    let e = &m.engine;
    assert!(e.rerun_from_agent(A, None).await.is_err());
    e.create_edge(A, B, AUTO, None).await?;
    e.create_edge(B, C, AUTO, None).await?;
    m.send("start").await?;
    let chat = e.list_chats(B).await?[0].id;
    assert!(e.rerun_from_agent(A, Some(chat)).await.is_err());
    e.rerun_from_agent(B, None).await?;
    m.idle().await?;
    {
        let calls = m.probe.calls.lock().await;
        assert_eq!(
            calls.iter().map(|c| c.agent).collect::<Vec<_>>(),
            [A, B, C, B, C]
        );
        assert_eq!(calls[1].prompt, calls[3].prompt);
    }
    e.send_with_attachments(
        chat,
        "read",
        vec![Attachment {
            preview: AttachmentPreview {
                name: "a.txt".into(),
                size: 4,
                thumbnail: None,
            },
            body: AttachmentBody::Text("file".into()),
        }],
    )
    .await?;
    m.idle().await?;
    e.rerun_from_agent(B, Some(chat)).await?;
    m.idle().await?;
    let calls = m.probe.calls.lock().await;
    assert!(calls[7].prompt.contains("a.txt") && calls[7].prompt.contains("file"));
    Ok(())
}

#[tokio::test]
async fn utility_model_and_daily_chat_limits_guard_api_calls() -> AppResult<()> {
    use axum::{routing::post, Json, Router};
    use providers::CancellationToken;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use uuid::Uuid;
    let m = Mesh::new().await?;
    let e = &m.engine;
    let requests = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    let server = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let service = ApiServiceConfig {
        id: ApiServiceId(Uuid::now_v7()),
        vendor: ApiVendor::OpenAi,
        name: "Guardrails".into(),
        base_url: Some(format!("http://{}", server.local_addr()?)),
        created_at: 1,
    };
    let router=Router::new().route("/v1/responses",post(move|Json(v):Json<Value>|async move{
 seen.lock().await.push(v["model"].clone());
 let event=json!({"type":"response.completed","response":{"output":[{"content":[{"type":"output_text","text":"short summary"}]}],"usage":{"input_tokens":4000,"output_tokens":1}}});
 format!("data: {event}\n\n")
 }));
    let task = tokio::spawn(async move {
        let _ = axum::serve(server, router).await;
    });
    e.save_api_service(&service).await?;
    e.save_api_service_key(service.id, &Uuid::now_v7().to_string())
        .await?;
    let mut settings = e.load_settings().await?;
    settings.compaction.keep_recent_turns = 1;
    settings.utility_model = Some(UtilityModelConfig {
        service_id: service.id,
        model: ModelId("gpt-4o".into()),
    });
    e.save_settings(&settings).await?;
    m.send("first").await?;
    m.send("second").await?;
    let summary = e.compact_chat(m.chat, CancellationToken::new()).await?;
    assert_eq!(summary.summary_text, "short summary");
    assert_eq!(*requests.lock().await, [json!("gpt-4o")]);
    let stats = e.api_budget_status(Some(m.chat)).await?;
    assert_eq!(stats.spent_nanos, 10_010_000);
    assert_eq!(stats.chat_spent_nanos, Some(stats.spent_nanos));
    assert_eq!(e.api_spending().await?[&service.id].replies, 0);
    let mut b = e.get_agent(B).await?;
    b.auth_mode = AuthMode::ApiKey {
        secret_key_name: service.secret_key(),
    };
    b.selected_model = Some(ModelId("gpt-4o".into()));
    e.update_agent(&b).await?;
    let chat = e.create_chat(B, "budget").await?.id;
    settings.api_budget = ApiBudgetSettings {
        daily_warn_cents: Some(1),
        daily_limit_cents: Some(3),
        chat_limit_cents: Some(1),
    };
    e.save_settings(&settings).await?;
    let mut events = e.subscribe();
    e.send_user_message(chat, "under limit").await?;
    m.idle().await?;
    let mut warned = false;
    while let Ok(event) = events.try_recv() {
        if matches!(event, Event::ApiBudgetWarning { .. }) {
            warned = true;
        }
    }
    assert!(warned);
    assert!(e.api_budget_status(Some(chat)).await?.exceeded);
    assert!(!e.api_budget_status(None).await?.exceeded);
    assert!(matches!(
        e.send_user_message(chat, "over").await,
        Err(AppError::Validation(_))
    ));
    e.create_edge(A, B, AUTO, None).await?;
    m.send("blocked auto").await?;
    assert_eq!(requests.lock().await.len(), 2);
    settings.api_budget.daily_limit_cents = Some(2);
    settings.api_budget.chat_limit_cents = None;
    e.save_settings(&settings).await?;
    assert!(e.api_budget_status(None).await?.exceeded);
    assert!(matches!(
        e.compact_chat(m.chat, CancellationToken::new()).await,
        Err(AppError::Validation(_))
    ));
    assert!(matches!(
        e.send_user_message(chat, "daily").await,
        Err(AppError::Validation(_))
    ));
    m.send("daily auto").await?;
    assert_eq!(requests.lock().await.len(), 2);
    // Each correction is billed separately and checked before the next request.
    b.verification_gate = Some(VerificationGateConfig {
        rule: VerificationRule::JsonObject,
        max_retries: 2,
    });
    e.update_agent(&b).await?;
    settings.api_budget.daily_limit_cents = Some(4);
    e.save_settings(&settings).await?;
    e.send_user_message(chat, "only two attempts left").await?;
    m.idle().await?;
    assert_eq!(requests.lock().await.len(), 4);
    assert_eq!(e.api_budget_status(None).await?.spent_nanos, 40_040_000);
    assert_eq!(e.api_spending().await?[&service.id].replies, 2);
    let replies = e.chat_usage(chat).await?;
    assert!(replies
        .values()
        .any(|receipt| receipt.requests == 2 && receipt.cost_nanos == 20_020_000));
    task.abort();
    settings.api_budget = Default::default();
    e.save_settings(&settings).await?;
    e.delete_api_service(service.id).await?;
    let fallback = e.compact_chat(m.chat, CancellationToken::new()).await?;
    assert!(fallback.summary_text.starts_with("Goal: test."));
    Ok(())
}
