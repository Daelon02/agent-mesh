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
    let mut committed = Vec::new();
    while let Ok(event) = rx.try_recv() {
        match event {
            Event::MessageDelta { text, .. } => deltas.push(text.to_string()),
            Event::MessageCommitted { message, .. } => committed.push(message),
            _ => {}
        }
    }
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
    let registry = ProviderRegistry::new(std::env::temp_dir());
    let ws = WorkspaceId(uuid::Uuid::nil());
    let mut config = agent(B, ws, ProviderKind::ChatGpt);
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
