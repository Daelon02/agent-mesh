//! The agent owning a chat determines access, independently of sidebar grouping.
use super::Server;
use axum::{
    extract::{Path, Request},
    http::StatusCode,
    RequestExt,
};
use core_domain::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceScope {
    #[default]
    FullAccess,
    ApprovalsOnly,
    Projects(Vec<WorkspaceId>),
}

pub(super) fn denied() -> StatusCode {
    tracing::warn!("Remote access denied by device scope");
    StatusCode::FORBIDDEN
}
impl DeviceScope {
    pub(super) fn allows(&self, id: WorkspaceId) -> bool {
        match self {
            Self::FullAccess => true,
            Self::ApprovalsOnly => false,
            Self::Projects(ids) => ids.contains(&id),
        }
    }
    pub(super) async fn agent(&self, s: &Server, id: AgentId) -> bool {
        s.engine
            .get_agent(id)
            .await
            .is_ok_and(|a| self.allows(a.workspace_id))
    }
    pub(super) async fn chat(&self, s: &Server, id: ChatId) -> bool {
        let Ok(c) = s.engine.get_chat(id).await else {
            return false;
        };
        self.agent(s, c.agent_id).await
    }
    pub(super) async fn message(&self, s: &Server, id: MessageId) -> bool {
        let Ok(m) = s.engine.get_message(id).await else {
            return false;
        };
        self.chat(s, m.chat_id).await
    }
    pub(super) async fn edge(&self, s: &Server, id: EdgeId) -> bool {
        let Ok(e) = s.engine.get_edge(id).await else {
            return false;
        };
        self.agent(s, e.source_agent_id).await && self.agent(s, e.target_agent_id).await
    }
    pub(super) async fn authorize_path(
        &self,
        s: &Server,
        req: &mut Request,
    ) -> Result<(), StatusCode> {
        if *self == Self::FullAccess {
            return Ok(());
        }
        match req.uri().path() {
            "/ws/v1"
            | "/api/v1/snapshot"
            | "/api/v1/approvals/approve"
            | "/api/v1/approvals/reject" => return Ok(()),
            _ if *self == Self::ApprovalsOnly => return Err(denied()),
            // JSON body identifiers are validated by the handlers.
            "/api/v1/chats" | "/api/v1/forward" => return Ok(()),
            _ => {}
        }
        let Path(params) = req
            .extract_parts::<Path<HashMap<String, String>>>()
            .await
            .map_err(|_| denied())?;
        let allowed = if let Some(id) = params.get("chat_id") {
            self.chat(
                s,
                serde_json::from_value(serde_json::Value::String(id.clone()))
                    .map_err(|_| denied())?,
            )
            .await
        } else if let Some(id) = params.get("message_id") {
            self.message(
                s,
                serde_json::from_value(serde_json::Value::String(id.clone()))
                    .map_err(|_| denied())?,
            )
            .await
        } else {
            false
        };
        if allowed {
            Ok(())
        } else {
            Err(denied())
        }
    }
}
