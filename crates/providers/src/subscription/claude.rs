//! Use the unmodified Claude Code executable and its own interactive sign-in.
use super::{
    process::{Pipe, TEXT_LIMIT},
    *,
};
use serde_json::{json, Value};
use std::process::Stdio;
use uuid::Uuid;

impl Client {
    pub(super) async fn claude_login(&self) -> AppResult<()> {
        // --console selects API billing. The default is browser subscription sign-in.
        const LOGIN_LIMIT: Duration = Duration::from_secs(90);
        let mut command = self.command().await?;
        let status = timeout(LOGIN_LIMIT,command.args(["auth","login"]).status())
            .await.map_err(|_|auth("Claude Code did not confirm sign-in. Claude Free is unsupported. Check the account in your browser and retry with Pro, Max or Ultra."))??;
        if !status.success() {
            return Err(auth(
                "Claude Code sign-in failed. Sign in with a Claude subscription.",
            ));
        }
        Ok(())
    }

    pub(super) async fn claude_status(&self) -> AppResult<crate::usage::Usage> {
        let status = timeout(
            Duration::from_secs(25),
            self.command()
                .await?
                .args(["auth", "status"])
                .stdout(Stdio::piped())
                .output(),
        )
        .await
        .map_err(|_| failure("Claude Code login check timed out"))??;
        if !status.status.success() {
            return Err(auth("Use Login to sign in with Claude Code"));
        }
        let account: Value = serde_json::from_slice(&status.stdout)
            .map_err(|_| failure("Update Claude Code to support auth status JSON"))?;
        subscription(&account)?;
        Ok(crate::usage::Usage::from_json(&account))
    }

    async fn claude(
        &self,
        session: Option<&str>,
        bridge: Option<&crate::tools::Bridge>,
    ) -> AppResult<(Pipe, Vec<ModelDescriptor>)> {
        let mut cmd = self.command().await?;
        cmd.args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--tools",
            "",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-chrome",
            "--permission-mode",
            "dontAsk",
            "--setting-sources",
            "",
            "--settings",
            r#"{"disableAllHooks":true}"#,
        ]);
        if let Some(bridge) = bridge {
            let config = json!({"mcpServers":{"mesh":{"type":"http","url":bridge.url,"headers":{"Authorization":"${AGENT_MESH_TOOL_AUTH}"}}}});
            cmd.env("AGENT_MESH_TOOL_AUTH", &bridge.auth)
                .arg("--mcp-config")
                .arg(config.to_string())
                .args(["--allowedTools", "mcp__mesh__*"]);
        } else {
            cmd.args(["--disallowedTools", "mcp__*"]);
        }
        if let Some(id) = session {
            Uuid::try_parse(id).map_err(|_| failure("Invalid Claude Code conversation ID"))?;
            cmd.args(["--resume", id]);
        }
        let mut pipe = Pipe::spawn(&mut cmd)?;
        let info = control(
            &mut pipe,
            "init",
            json!({"subtype":"initialize","hooks":{}}),
        )
        .await?;
        let account = &info["account"];
        if account["subscriptionType"]
            .as_str()
            .is_some_and(|v| !personal_plan(v))
            || account["apiKeySource"]
                .as_str()
                .is_some_and(|s| !matches!(s, "none" | ""))
            || account["apiProvider"]
                .as_str()
                .is_some_and(|s| !s.eq_ignore_ascii_case("firstParty"))
        {
            return Err(auth(
                "Claude Code is using API billing. Select your Claude subscription.",
            ));
        }
        let models = info["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let id = model["value"]
                    .as_str()
                    .filter(|v| !v.is_empty() && *v != "default")?;
                Some(descriptor(
                    ProviderKind::ClaudeDesktop,
                    id,
                    model["displayName"].as_str().unwrap_or(id),
                ))
            })
            .collect();
        Ok((pipe, models))
    }

    pub(super) async fn claude_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        let (pipe, list) = self.claude(None, None).await?;
        pipe.stop().await;
        Ok(list)
    }
    pub(super) async fn claude_reply(
        &self,
        req: &ChatRequest,
        checks: &SubscriptionChecks,
    ) -> AppResult<StreamOutput> {
        let bridge = crate::tools::Bridge::open(req).await?;
        let (mut pipe, models) = self
            .claude(req.external_thread_id.as_deref(), bridge.as_ref())
            .await?;
        if let Some(model) = &req.model {
            if !models.iter().any(|m| m.model_id == *model) {
                return Err(failure(
                    "Claude Code model unavailable. Refresh Models or select Default.",
                ));
            }
            control(
                &mut pipe,
                "model",
                json!({"subtype":"set_model","model":model.0}),
            )
            .await?;
        }
        pipe.send(json!({"type":"user","message":{"role":"user","content":req.anthropic_content(&prompt(req))},"parent_tool_use_id":null})).await?;
        req.progress(ReplyStage::Waiting).await?;
        let mut out = StreamOutput::start(req);
        loop {
            let msg = pipe.read().await?;
            if !msg["parent_tool_use_id"].is_null() {
                continue;
            }
            match msg["type"].as_str() {
                Some("system") if msg["subtype"] == "init" => {
                    if msg["apiKeySource"]
                        .as_str()
                        .is_some_and(|s| !matches!(s, "none" | ""))
                    {
                        return Err(auth(
                            "Claude Code reported an API key. Subscription required.",
                        ));
                    }
                    bind(&mut out, req, &msg).await?;
                }
                Some("system") if msg["subtype"] == "status" && msg["status"] == "compacting" => {
                    req.progress(ReplyStage::Compacting).await?
                }
                Some("system") if msg["subtype"] == "compact_boundary" => {
                    req.progress(ReplyStage::Waiting).await?
                }
                Some("rate_limit_event") => {
                    if let Some(limit) = crate::usage::claude_limit(&msg) {
                        let mut limits = checks.limits.lock().await;
                        limits.retain(|old| old.label != limit.label);
                        limits.push(limit);
                    }
                }
                Some("stream_event") => {
                    let event = &msg["event"];
                    if event["type"] == "content_block_start"
                        && event["content_block"]["type"] == "thinking"
                    {
                        req.progress(ReplyStage::Thinking).await?;
                    }
                    if event["type"] == "content_block_delta"
                        && event["delta"]["type"] == "text_delta"
                    {
                        let text = event["delta"]["text"]
                            .as_str()
                            .ok_or_else(|| failure("Invalid Claude Code text"))?;
                        if out.full_text.len() + text.len() > TEXT_LIMIT {
                            return Err(failure("Reply too large"));
                        }
                        out.delta(req, text.to_owned()).await?;
                    }
                }
                Some("result") => {
                    if msg["is_error"] != false || msg["subtype"] != "success" {
                        return Err(failure(
                            "Claude Code did not complete the turn. Check sign-in and plan limits.",
                        ));
                    }
                    bind(&mut out, req, &msg).await?;
                    if let Some(full) = msg["result"].as_str().filter(|s| !s.is_empty()) {
                        out.full_text = full.to_owned();
                    }
                    pipe.stop().await;
                    return out.finish(req).await;
                }
                Some("control_request") => {
                    return Err(failure("Claude Code requested an unsupported action"))
                }
                _ => {}
            }
        }
    }
}

async fn bind(out: &mut StreamOutput, req: &ChatRequest, msg: &Value) -> AppResult<()> {
    let session = msg["session_id"]
        .as_str()
        .ok_or_else(|| failure("Missing Claude Code session ID"))?;
    Uuid::try_parse(session).map_err(|_| failure("Invalid Claude Code session ID"))?;
    out.bind(req, session.into()).await
}

fn personal_plan(plan: &str) -> bool {
    matches!(plan.to_ascii_lowercase().as_str(), "pro" | "max" | "ultra")
}

fn subscription(account: &Value) -> AppResult<()> {
    let personal = account["loggedIn"] == true
        && account["authMethod"] == "claude.ai"
        && account["subscriptionType"]
            .as_str()
            .is_some_and(personal_plan)
        && account["apiProvider"]
            .as_str()
            .is_none_or(|p| p.eq_ignore_ascii_case("firstParty"));
    if !personal {
        return Err(auth(
            "Claude Code requires Pro, Max or Ultra. Free, API and unverified accounts are disabled.",
        ));
    }
    Ok(())
}

// Ask the official streaming client for the models it advertises before
// sending any prompt. Control messages do not consume a generation.
async fn control(pipe: &mut Pipe, id: &str, request: Value) -> AppResult<Value> {
    pipe.send(json!({"type":"control_request","request_id":id,"request":request}))
        .await?;
    loop {
        let mut msg = pipe.read().await?;
        if msg["type"] == "control_response" && msg["response"]["request_id"] == id {
            if msg["response"]["subtype"] != "success" {
                return Err(failure(
                    "Claude Code rejected the request. Check version and model access.",
                ));
            }
            return Ok(msg["response"]["response"].take());
        }
        if msg["type"] == "result" || msg["type"] == "control_request" {
            return Err(failure("Claude Code initialization failed"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_non_subscription_billing() {
        for method in [
            "api_key",
            "api_key_helper",
            "third_party",
            "oauth_token",
            "none",
        ] {
            assert!(subscription(
                &json!({"loggedIn":true,"authMethod":method,"subscriptionType":"pro"})
            )
            .is_err());
        }
        assert!(subscription(&json!({"loggedIn":true,"authMethod":"claude.ai"})).is_err());
        assert!(subscription(
            &json!({"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"free"})
        )
        .is_err());
        for plan in ["pro", "max", "ultra"] {
            assert!(subscription(
                &json!({"loggedIn":true,"authMethod":"claude.ai","subscriptionType":plan})
            )
            .is_ok());
        }
    }
}
