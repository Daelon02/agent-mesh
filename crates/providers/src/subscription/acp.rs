//! ACP v1 over stdio. The CLI owns the Google browser flow.
use super::{
    process::{Pipe, TEXT_LIMIT},
    *,
};
use serde_json::{json, Value};
use std::process::Stdio;
use tokio::process::Command;

const PERSONAL: &str = "oauth-personal";
// Per-process overrides only. Never rewrite the user's Antigravity configuration.
const SETTINGS: &str = r#"{"useG1Credits":false,"modelProvider":"","gcp":{"project":""},"toolPermission":"strict","disableSlashCommands":true}"#;
struct Acp {
    pipe: Pipe,
    next: u64,
    init: Value,
    bridge_name: String,
}
impl Client {
    pub(super) async fn agy(&self) -> AppResult<Command> {
        let mut cmd = self.command().await?;
        cmd.args(["--settings", SETTINGS]);
        Ok(cmd)
    }
    pub(super) async fn google_status(&self) -> AppResult<()> {
        let status = timeout(
            Duration::from_secs(20),
            self.agy().await?.args(["login", "--status"]).status(),
        )
        .await
        .map_err(|_| failure("Antigravity login status timed out"))??;
        // Some ACP clients (including agy 1.5.16) have no login or usage
        // subcommands. Only accept an explicit personal tier in this case.
        if status.code() == Some(2) {
            return timeout(Duration::from_secs(30), async {
                let mut acp = self.acp().await?;
                let (_, session) = self.session(&mut acp, None, None).await?;
                acp.pipe.stop().await;
                if personal_tier(&session) {
                    Ok(())
                } else {
                    Err(auth("Cannot verify personal Antigravity subscription"))
                }
            })
            .await
            .map_err(|_| failure("Antigravity account check timed out"))?;
        }
        if !status.success() {
            return Err(auth(
                "Use Login with a personal Google account in Antigravity.",
            ));
        }
        // login --status alone also succeeds for non-personal identities.
        // The vendor's quota command is unavailable for API-key authentication.
        let usage = timeout(
            Duration::from_secs(25),
            self.agy()
                .await?
                .arg("usage")
                .stdout(Stdio::piped())
                .output(),
        )
        .await
        .map_err(|_| failure("Antigravity quota check timed out"))??;
        let summary = String::from_utf8_lossy(&usage.stdout).to_ascii_lowercase();
        if !usage.status.success()
            || !summary
                .lines()
                .any(|line| line.contains("gemini") && line.bytes().any(|b| b.is_ascii_digit()))
            || [
                "pay-as-you-go",
                "gemini enterprise",
                "gemini team",
                "api key",
                "agent platform",
            ]
            .iter()
            .any(|billing| summary.contains(billing))
        {
            return Err(auth("Cannot verify Gemini plan quota. Select your personal plan in Antigravity and check agy usage."));
        }
        Ok(())
    }
    async fn acp(&self) -> AppResult<Acp> {
        let pipe = Pipe::spawn(self.agy().await?.args(["acp", "--sandbox"]))?;
        let mut acp = Acp {
            pipe,
            next: 0,
            init: Value::Null,
            bridge_name: format!("mesh{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
        };
        acp.init = acp
            .call(
                "initialize",
                json!({
                    "protocolVersion":1,"clientCapabilities":{},
                    "clientInfo":{"name":"agent-mesh","version":env!("CARGO_PKG_VERSION")}
                }),
                None,
            )
            .await?;
        if acp.init["protocolVersion"] != 1 {
            return Err(failure("Antigravity must support ACP v1"));
        }
        Ok(acp)
    }
    pub(super) async fn google_login(&self) -> AppResult<()> {
        let mut acp = self.acp().await?;
        if !acp.init["authMethods"].as_array().is_some_and(|methods| {
            methods
                .iter()
                .any(|v| v["id"] == PERSONAL && v["type"] != "terminal")
        }) {
            // Some versions omit sign-in methods for an existing session.
            acp.pipe.stop().await;
            return self
                .google_status()
                .await
                .map_err(|_| failure("Update Antigravity CLI to use browser login via ACP"));
        }
        acp.call("authenticate", json!({"methodId":PERSONAL}), None)
            .await?;
        acp.pipe.stop().await;
        Ok(())
    }
    async fn session(
        &self,
        acp: &mut Acp,
        id: Option<&str>,
        bridge: Option<&crate::tools::Bridge>,
    ) -> AppResult<(String, Value)> {
        let cwd = std::path::absolute(&self.dir)?;
        let mut params = json!({"cwd":cwd,"mcpServers":[]});
        if let Some(b) = bridge {
            params["mcpServers"] = json!([{"name":acp.bridge_name,"type":"http","url":b.url,"headers":[{"name":"Authorization","value":b.auth}]}]);
        }
        let method = if let Some(id) = id {
            params["sessionId"] = json!(id);
            if acp.init["agentCapabilities"]["sessionCapabilities"]["resume"].is_object() {
                "session/resume"
            } else if acp.init["agentCapabilities"]["loadSession"] == true {
                "session/load"
            } else {
                return Err(failure(
                    "Antigravity cannot reopen this chat. Update the CLI.",
                ));
            }
        } else {
            "session/new"
        };
        // Ignore all replayed history during load.
        let session = acp.call(method, params, None).await?;
        let key = session["sessionId"]
            .as_str()
            .or(id)
            .ok_or_else(|| failure("Missing ACP session ID"))?;
        crate::validate_thread(key)?;
        if id.is_some_and(|existing| existing != key) {
            return Err(failure("Wrong ACP session"));
        }
        Ok((key.to_owned(), session))
    }
    pub(super) async fn gemini_models(&self) -> AppResult<Vec<ModelDescriptor>> {
        let mut acp = self.acp().await?;
        let (_, session) = self.session(&mut acp, None, None).await?;
        let list = models(&session)?;
        acp.pipe.stop().await;
        Ok(list)
    }

    pub(super) async fn gemini_reply(
        &self,
        req: &ChatRequest,
        cancel: &CancellationToken,
    ) -> AppResult<StreamOutput> {
        let bridge = crate::tools::Bridge::open(req).await?;
        let (mut acp, id, session) = cancellable(cancel, async {
            let mut acp = self.acp().await?;
            let (id, session) = self
                .session(&mut acp, req.external_thread_id.as_deref(), bridge.as_ref())
                .await?;
            Ok((acp, id, session))
        })
        .await?;
        let mut out = StreamOutput::start(req);
        let turn = async {
            let list = models(&session)?;
            let chosen = match &req.model {
                Some(model) => list.iter().find(|m| m.model_id == *model),
                None => list
                    .iter()
                    .find(|m| Some(m.model_id.0.as_str()) == current(&session))
                    .or_else(|| list.first()),
            }
            .ok_or_else(|| {
                failure("Gemini model unavailable. Refresh Models and choose another.")
            })?;
            let model = &chosen.model_id.0;
            if current(&session) != Some(model.as_str()) {
                if option(&session).is_some() {
                    let applied = acp
                        .call(
                            "session/set_config_option",
                            json!({"sessionId":id,"configId":"model","value":model}),
                            None,
                        )
                        .await?;
                    if current(&applied) != Some(model.as_str()) {
                        return Err(failure("Antigravity did not select this model"));
                    }
                } else {
                    acp.call(
                        "session/set_model",
                        json!({"sessionId":id,"modelId":model}),
                        None,
                    )
                    .await?;
                }
            }
            let mut parts = vec![json!({"type":"text","text":prompt(req)})];
            if !req.images.is_empty()
                && acp.init["agentCapabilities"]["promptCapabilities"]["image"] != true
            {
                return Err(AppError::Attachment(
                    "This Antigravity ACP client does not accept images.",
                ));
            }
            parts.extend(req.images.iter().map(
                |image| json!({"type":"image","data":image.data,"mimeType":image.media_type}),
            ));
            out.bind(req, id.clone()).await?;
            let reply = acp
                .call(
                    "session/prompt",
                    json!({"sessionId":id,"prompt":parts}),
                    Some((req, &mut out)),
                )
                .await?;
            match reply["stopReason"].as_str() {
                Some("end_turn") => out.finish(req).await,
                Some("cancelled") => Err(AppError::Cancelled),
                _ => Err(failure("Antigravity stopped before completing the reply")),
            }
        };
        let result = cancellable(cancel, turn).await;
        if cancel.is_cancelled() {
            let _ = timeout(
                Duration::from_millis(200),
                acp.pipe.send(
                    json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":id}}),
                ),
            )
            .await;
        }
        acp.pipe.stop().await;
        result
    }
}

impl Acp {
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        mut streaming: Option<(&ChatRequest, &mut StreamOutput)>,
    ) -> AppResult<Value> {
        self.next += 1;
        self.pipe
            .send(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .await?;
        if let Some((req, _)) = &streaming {
            req.progress(ReplyStage::Waiting).await?;
        }
        let mut thinking = false;
        loop {
            let mut msg = self.pipe.read().await?;
            if msg["jsonrpc"] != "2.0" {
                return Err(failure("Invalid ACP response"));
            }
            if let Some(name) = msg["method"].as_str() {
                if let Some(id) = msg.get("id") {
                    let reply = if name == "session/request_permission" {
                        let p = &msg["params"];
                        let selected = streaming.as_ref().and_then(|(req, out)| {
                            let session = out.external_thread_id.as_deref()?;
                            let host = req.tools.as_ref()?;
                            bridge_permission(p, session, &self.bridge_name, &host.tools())
                        });
                        let outcome = match selected {
                            Some(option) => json!({"outcome":"selected","optionId":option}),
                            None => json!({"outcome":"cancelled"}),
                        };
                        json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client request"}})
                    };
                    self.pipe.send(reply).await?;
                } else if let ("session/update", Some((req, out))) = (name, streaming.as_mut()) {
                    let p = &msg["params"];
                    let update = &p["update"];
                    if p["sessionId"].as_str() != out.external_thread_id.as_deref() {
                        continue;
                    }
                    if update["sessionUpdate"] == "agent_thought_chunk" && !thinking {
                        req.progress(ReplyStage::Thinking).await?;
                        thinking = true;
                    }
                    if update["sessionUpdate"] == "agent_message_chunk"
                        && update["content"]["type"] == "text"
                    {
                        thinking = false;
                        let text = update["content"]["text"]
                            .as_str()
                            .ok_or_else(|| failure("Invalid ACP message"))?;
                        if out.full_text.len() + text.len() > TEXT_LIMIT {
                            return Err(failure("Reply too large"));
                        }
                        out.delta(req, text.to_owned()).await?;
                    }
                }
                continue;
            }
            if msg["id"] != self.next {
                return Err(failure("Unexpected ACP request ID"));
            }
            if let Some(error) = msg.get("error") {
                return Err(match error["code"].as_i64() {
                    Some(-32000) => auth("Sign in with Google using Login"),
                    Some(-32002) => failure("Antigravity session missing. Start a new chat."),
                    _ if method == "authenticate" => auth("Google sign-in was not completed"),
                    _ => {
                        failure("Antigravity request failed. Check the CLI and subscription quota.")
                    }
                });
            }
            return msg
                .get_mut("result")
                .map(Value::take)
                .ok_or_else(|| failure("Missing ACP result"));
        }
    }
}

// Only the per-run loopback bridge may request a single dispatch. The
// orchestrator still decides Inbox vs Auto before contacting the MCP peer.
fn bridge_permission<'a>(
    p: &'a Value,
    session: &str,
    bridge: &str,
    tools: &[crate::ToolSpec],
) -> Option<&'a str> {
    let t = &p["toolCall"];
    if p["sessionId"] != session || t["kind"] != "other" {
        return None;
    }
    let name = t["name"]
        .as_str()?
        .strip_prefix(&format!("mcp_{bridge}_"))?;
    if !tools.iter().any(|tool| name == tool.name) {
        return None;
    }
    p["options"]
        .as_array()?
        .iter()
        .find(|o| o["kind"] == "allow_once")?["optionId"]
        .as_str()
}
fn option(session: &Value) -> Option<&Value> {
    session["configOptions"]
        .as_array()?
        .iter()
        .find(|v| v["id"] == "model")
}
fn current(session: &Value) -> Option<&str> {
    option(session)
        .and_then(|v| v["currentValue"].as_str())
        .or_else(|| session["models"]["currentModelId"].as_str())
}
fn models(session: &Value) -> AppResult<Vec<ModelDescriptor>> {
    let items = option(session)
        .map(|v| &v["options"])
        .unwrap_or(&session["models"]["availableModels"]);
    let mut list = Vec::new();
    for group in items.as_array().into_iter().flatten() {
        for item in group["options"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(group))
        {
            let Some(id) = item["value"]
                .as_str()
                .or_else(|| item["modelId"].as_str())
                .filter(|id| !id.is_empty())
            else {
                continue;
            };
            let label = item["name"].as_str().unwrap_or(id);
            if [id, label]
                .iter()
                .any(|v| v.to_ascii_lowercase().contains("gemini"))
            {
                list.push(descriptor(ProviderKind::Gemini, id, label));
            }
        }
    }
    if list.is_empty() {
        return Err(failure(
            "Antigravity returned no Gemini models for this account",
        ));
    }
    Ok(list)
}
fn personal_tier(session: &Value) -> bool {
    matches!(
        session["_meta"]["antigravity"]["tier"]["id"].as_str(),
        Some("g1-pro-tier" | "g1-ultra-tier")
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn acp_only_dispatches_current_mesh_tools_once() {
        let tools = [crate::ToolSpec {
            name: "mesh_0_read_marker".into(),
            description: String::new(),
            schema: json!({}),
        }];
        let mut p = json!({
            "sessionId":"session-a",
            "toolCall":{"name":"mcp_mesh123_mesh_0_read_marker","kind":"other"},
            "options":[{"kind":"allow_always","optionId":"always"},{"kind":"allow_once","optionId":"once"}]
        });
        let decision =
            |v: &Value| bridge_permission(v, "session-a", "mesh123", &tools).map(str::to_owned);
        assert_eq!(decision(&p).as_deref(), Some("once"));
        assert!(bridge_permission(&p, "session-b", "mesh123", &tools).is_none());
        assert!(bridge_permission(&p, "session-a", "another", &tools).is_none());
        assert!(bridge_permission(&p, "session-a", "mesh123", &[]).is_none());
        for kind in ["execute", "edit", "delete", "read"] {
            p["toolCall"]["kind"] = json!(kind);
            assert!(decision(&p).is_none());
        }
        p["toolCall"]["kind"] = json!("other");
        p["options"] = json!([{"kind":"allow_always","optionId":"always"}]);
        assert!(decision(&p).is_none());
    }
    #[test]
    fn acp_requires_explicit_personal_subscription() {
        for (id, allowed) in [
            ("g1-pro-tier", true),
            ("api-key", false),
            ("enterprise", false),
            ("", false),
        ] {
            assert_eq!(
                personal_tier(&json!({"_meta":{"antigravity":{"tier":{"id":id}}}})),
                allowed
            );
        }
        assert!(!personal_tier(&json!({})));
    }
}
