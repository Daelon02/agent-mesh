//! Verification uses only the saved configuration. Model output never becomes
//! an executable, argument, working directory or environment variable.
use super::{MeshOrchestrator, OrchestratorEvent as Event, VerificationApproval};
use core_domain::*;
use providers::CancellationToken;
use std::{collections::HashMap, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, sync::oneshot, time::timeout};
use uuid::Uuid;

pub(super) type PendingChecks =
    HashMap<VerificationId, (VerificationApproval, oneshot::Sender<bool>)>;
const APPROVAL: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_LIMIT: u64 = 64 * 1024;

pub(super) enum Verdict {
    Pass,
    Retry(String),
    Denied,
}
impl Verdict {
    pub fn summary(&self) -> &str {
        match self {
            Self::Pass => "Verification passed",
            Self::Retry(detail) => detail,
            Self::Denied => "Verification denied or timed out",
        }
    }
}

fn json_object(text: &str) -> bool {
    let mut lines = text.lines();
    let mut json = String::new();
    let value = if lines.any(|line| line.trim().eq_ignore_ascii_case("```json")) {
        let mut closed = false;
        for line in lines {
            if line.trim() == "```" {
                closed = true;
                break;
            }
            json.push_str(line);
            json.push('\n');
        }
        if !closed {
            return false;
        }
        json.as_str()
    } else {
        text
    };
    matches!(
        serde_json::from_str::<serde_json::Value>(value),
        Ok(serde_json::Value::Object(_))
    )
}
fn markers(text: &str, required: &[String], sections: bool) -> Verdict {
    let missing: Vec<_> = required
        .iter()
        .filter(|marker| {
            if sections {
                !text.lines().any(|line| {
                    let line = line
                        .trim_start()
                        .trim_start_matches('#')
                        .trim_start()
                        .trim_start_matches("**");
                    let heading = marker
                        .trim()
                        .trim_start_matches('#')
                        .trim_start()
                        .trim_start_matches("**");
                    !heading.is_empty()
                        && line.strip_prefix(heading).is_some_and(|rest| {
                            rest.is_empty() || rest.starts_with([':', ' ', '*', '\t'])
                        })
                })
            } else {
                !text.contains(marker.trim())
            }
        })
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        Verdict::Pass
    } else {
        let mut detail = format!(
            "Missing {}: {}",
            if sections { "sections" } else { "markers" },
            missing.join(", ")
        );
        detail.truncate(detail.floor_char_boundary(1900));
        Verdict::Retry(detail)
    }
}

impl MeshOrchestrator {
    pub async fn decide_verification(&self, id: VerificationId, allow: bool) -> AppResult<()> {
        let (_, answer) = self
            .checks
            .lock()
            .await
            .remove(&id)
            .ok_or_else(|| AppError::NotFound("Verification request".into()))?;
        answer.send(allow).map_err(|_| AppError::Cancelled)
    }
    async fn approve_check(
        &self,
        request: VerificationApproval,
        cancel: &CancellationToken,
    ) -> AppResult<bool> {
        let (tx, rx) = oneshot::channel();
        let id = request.id;
        self.checks.lock().await.insert(id, (request.clone(), tx));
        self.emit(Event::VerificationApprovalRequested { request });
        let result = tokio::select! {biased;
        _=cancel.cancelled()=>Err(AppError::Cancelled),
        decision=timeout(APPROVAL,rx)=>Ok(matches!(decision,Ok(Ok(true))))
        };
        self.checks.lock().await.remove(&id);
        self.emit(Event::VerificationApprovalClosed { id });
        result
    }
    pub(super) async fn verify(
        &self,
        agent: &AgentConfig,
        chat_id: ChatId,
        run_id: RunId,
        text: &str,
        cancel: &CancellationToken,
    ) -> AppResult<Verdict> {
        let Some(config) = &agent.verification_gate else {
            return Ok(Verdict::Pass);
        };
        config.validate()?;
        if cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        Ok(match &config.rule {
            VerificationRule::JsonObject if json_object(text) => Verdict::Pass,
            VerificationRule::JsonObject => Verdict::Retry(
                "Return a valid JSON object, optionally in a fenced JSON block.".into(),
            ),
            VerificationRule::ContainsAll(values) => markers(text, values, false),
            VerificationRule::RequiredSections(values) => markers(text, values, true),
            VerificationRule::Command {
                program,
                args,
                working_dir,
                approval,
            } => {
                if *approval == GateApprovalPolicy::AskInInbox {
                    let request = VerificationApproval {
                        id: VerificationId(Uuid::now_v7()),
                        agent_id: agent.id,
                        chat_id,
                        run_id,
                        program: program.clone(),
                        args: args.clone(),
                        working_dir: working_dir.clone(),
                    };
                    if !self.approve_check(request, cancel).await? {
                        return Ok(Verdict::Denied);
                    }
                }
                if self.get_agent(agent.id).await?.verification_gate != agent.verification_gate {
                    return Ok(Verdict::Denied);
                }
                tokio::select! {biased;
                _=cancel.cancelled()=>return Err(AppError::Cancelled),
                r=timeout(TIMEOUT,execute(program,args,working_dir))=>match r{
                Ok(Ok(v))=>v,
                Ok(Err(_))=>Verdict::Retry("Could not run the configured check.".into()),
                Err(_)=>Verdict::Retry("Check timed out after 60 seconds.".into())
                }
                }
            }
        })
    }
}

async fn execute(program: &str, args: &[String], dir: &str) -> std::io::Result<Verdict> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in [
        "PATH",
        "SystemRoot",
        "HOME",
        "USERPROFILE",
        "TEMP",
        "TMP",
        "APPDATA",
        "LOCALAPPDATA",
        "LANG",
    ] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn()?;
    let mut bytes = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        stderr.take(OUTPUT_LIMIT).read_to_end(&mut bytes).await?;
    }
    let status = child.wait().await?;
    if status.success() {
        return Ok(Verdict::Pass);
    }
    // Do not echo arbitrary stderr into the model, event bus or logs. Only
    // extract compiler error codes, which are useful without local paths/data.
    let mut detail = format!("Configured check failed ({status}).");
    for word in String::from_utf8_lossy(&bytes).split(|c: char| !c.is_ascii_alphanumeric()) {
        if word.len() == 5
            && word.starts_with('E')
            && word[1..].bytes().all(|c| c.is_ascii_digit())
            && detail.len() < 1900
        {
            detail.push(' ');
            detail.push_str(word);
        }
    }
    Ok(Verdict::Retry(detail))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_objects_and_literal_markers() {
        assert!(json_object(" {\"ok\":true} "));
        assert!(!json_object("[{}]"));
        assert!(!json_object("```json\n{}\n"));
        assert!(matches!(
            markers(
                "## Огляд\nПлан: зроблено",
                &["## Огляд".into(), "План".into()],
                true
            ),
            Verdict::Pass
        ));
        assert!(matches!(
            markers("a literal [.*]", &["[.*]".into()], false),
            Verdict::Pass
        ));
        assert!(!matches!(
            markers("nothing", &["[.*]".into()], false),
            Verdict::Pass
        ));
    }
}
