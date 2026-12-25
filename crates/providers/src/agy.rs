//! Optional direct adapter for https://antigravity.google/docs/cli/headless/
use core_domain::{AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind};
use serde::Deserialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

use crate::{failure, ChatRequest, StreamOutput};

pub(crate) struct Cli {
    executable: PathBuf,
    project: PathBuf,
}

impl Cli {
    pub fn new(executable: &Path, project: &Path) -> AppResult<Self> {
        if !executable.is_absolute()
            || !executable.is_file()
            || !project.is_absolute()
            || !project.is_dir()
        {
            return Err(AppError::Validation(
                "expected absolute agy executable and project paths".into(),
            ));
        }
        Ok(Self {
            executable: executable.to_owned(),
            project: project.to_owned(),
        })
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        cmd.current_dir(&self.project)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd
    }

    pub async fn usage(&self) -> AppResult<crate::usage::Usage> {
        crate::subscription::agy_usage(self.command()).await
    }

    pub async fn models(&self) -> AppResult<Vec<ModelDescriptor>> {
        let output = timeout(
            Duration::from_secs(20),
            self.command().arg("models").output(),
        )
        .await
        .map_err(|_| failure("agy models timed out"))??;
        if !output.status.success() {
            return Err(failure("agy models failed"));
        }
        let text =
            std::str::from_utf8(&output.stdout).map_err(|_| failure("invalid agy model list"))?;
        parse_models(text)
    }

    pub async fn with_tools(
        &self,
        req: &ChatRequest,
        cancel: &crate::CancellationToken,
    ) -> AppResult<StreamOutput> {
        crate::subscription::agy_with_tools(&self.executable, &self.project, req, cancel).await
    }
    pub async fn reply(&self, request: &ChatRequest) -> AppResult<StreamOutput> {
        let mut cmd = self.command();
        cmd.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ]);
        if let Some(id) = &request.external_thread_id {
            cmd.arg("--conversation").arg(id);
        }
        if let Some(model) = &request.model {
            if !model
                .0
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                || model.0.starts_with('-')
            {
                return Err(AppError::Validation("invalid agy model slug".into()));
            }
            cmd.arg("--model").arg(&model.0);
        }
        let mut child = cmd.stdin(Stdio::piped()).spawn()?;
        let input = json!({"event":"user","message":{"content":request.combined_prompt()}});
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| failure("missing agy input"))?;
        stdin.write_all(format!("{input}\n").as_bytes()).await?;
        drop(stdin);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| failure("missing agy output"))?;
        let output = read_turn(BufReader::new(stdout), request).await?;
        if !child.wait().await?.success() {
            return Err(failure("agy exited with an error"));
        }
        output.finish(request).await
    }
}

fn parse_models(text: &str) -> AppResult<Vec<ModelDescriptor>> {
    let models: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let (id, name) = line.trim().split_once(char::is_whitespace)?;
            Some(ModelDescriptor {
                provider_kind: ProviderKind::Antigravity,
                auth_channel: AuthChannel::LocalDesktop,
                model_id: ModelId(id.into()),
                display_name: name.trim().into(),
                tier_hint: None,
            })
        })
        .collect();
    if models.is_empty() {
        return Err(failure("no agy models available"));
    }
    Ok(models)
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    StepUpdate {
        step_update: Step,
    },
    Result {
        result: Completion,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Step {
    conversation_id: String,
    step_type: String,
    text_delta: Option<String>,
}

#[derive(Deserialize)]
struct Completion {
    status: String,
    conversation_id: String,
    response: String,
}

async fn read_turn(
    reader: impl AsyncBufRead + Unpin,
    request: &ChatRequest,
) -> AppResult<StreamOutput> {
    let mut output = StreamOutput::start(request);
    let mut lines = reader.lines();
    while let Some(line) = lines.next_line().await? {
        let event: Event =
            serde_json::from_str(&line).map_err(|_| failure("invalid agy stream event"))?;
        match event {
            Event::StepUpdate { step_update: step } => {
                output.bind(request, step.conversation_id).await?;
                if let ("agent_response", Some(text)) = (step.step_type.as_str(), step.text_delta) {
                    output.delta(request, text).await?;
                }
            }
            Event::Result { result } if result.status == "SUCCESS" => {
                output.bind(request, result.conversation_id).await?;
                output.full_text = result.response;
                return Ok(output);
            }
            Event::Result { .. } => return Err(failure("agy generation failed")),
            Event::Other => {}
        }
    }
    Err(failure("agy stream ended without a result"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StreamChunk;

    #[tokio::test]
    async fn parses_models_and_only_streams_assistant_steps() -> AppResult<()> {
        let models = parse_models("slug-1  First model\nslug-2  Second model\n")?;
        assert_eq!(models[1].display_name, "Second model");
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let mut request = ChatRequest::new("prompt");
        request.events = Some(tx);
        let records = br#"{"event":"init","init":{}}
{"event":"step_update","step_update":{"conversation_id":"abc","step_type":"tool","text_delta":"ignored"}}
{"event":"step_update","step_update":{"conversation_id":"abc","step_type":"agent_response","text_delta":"Hello"}}
{"event":"result","result":{"conversation_id":"abc","status":"SUCCESS","response":"Hello!"}}"#;
        let output = read_turn(&records[..], &request).await?;
        assert_eq!(output.full_text, "Hello!");
        assert_eq!(output.external_thread_id.as_deref(), Some("abc"));
        assert!(matches!(
            rx.try_recv(),
            Ok(StreamChunk::ExternalThreadBound { .. })
        ));
        assert!(matches!(rx.try_recv(), Ok(StreamChunk::Delta { text }) if text == "Hello"));
        assert!(rx.try_recv().is_err());
        Ok(())
    }
}
