use crate::{
    catalog::busy, now_ms, validate_text, ActiveRun, Entity, MeshOrchestrator,
    OrchestratorEvent as Event, State,
};
use core_domain::{
    validate_attachments, AgentConfig, AgentId, AppError, AppResult, Attachment, AttachmentPreview,
    ChatId, ChatMessage, ChatThread, MessageId, MessageOrigin, MessageRole, RunId, RunState,
};
use providers::{AgentProvider, CancellationToken, ChatRequest, StreamChunk, StreamOutput};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;
use uuid::Uuid;

const CHANNEL_SIZE: usize = 32;
// Allow the browser adapter to stop generation and close the dedicated tab.
const CANCEL_GRACE: Duration = Duration::from_secs(20);

pub(super) struct UserInput {
    pub extra_sources: Vec<crate::Delivery>,
    pub composer: Option<crate::DraftKey>,
    pub prompt: String,
    pub files: Vec<Attachment>,
}

struct Job {
    reply_id: MessageId,
    input_id: MessageId,
    run_id: RunId,
    agent: AgentConfig,
    chat: ChatThread,
    input: UserInput,
    hop: u8,
    cancel: CancellationToken,
    provider: Arc<dyn AgentProvider>,
}

impl MeshOrchestrator {
    pub async fn send_user_message(&self, chat_id: ChatId, prompt: &str) -> AppResult<RunId> {
        self.send_with_attachments(chat_id, prompt, Vec::new())
            .await
    }

    pub async fn attachment_text(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<String>> {
        self.repo.attachment_text(message, ordinal).await
    }

    pub async fn attachment_bytes(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>> {
        self.repo.attachment_bytes(message, ordinal).await
    }

    pub async fn attachment_image(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<Option<Vec<u8>>> {
        self.repo.attachment_image(message, ordinal).await
    }

    pub async fn attachment_index(
        &self,
        chat: ChatId,
    ) -> AppResult<Vec<core_domain::AttachmentInfo>> {
        self.repo.attachment_index(chat).await
    }

    pub async fn attachment_preview(
        &self,
        message: MessageId,
        ordinal: u32,
    ) -> AppResult<AttachmentPreview> {
        self.repo.attachment_preview(message, ordinal).await
    }

    pub async fn attachment_previews(
        &self,
        chat: ChatId,
    ) -> AppResult<Vec<(MessageId, AttachmentPreview)>> {
        self.repo.attachment_previews(chat).await
    }

    pub async fn send_with_attachments(
        &self,
        composer: impl Into<crate::DraftKey>,
        prompt: &str,
        files: Vec<Attachment>,
    ) -> AppResult<RunId> {
        let composer = composer.into();
        self.send_direct(
            composer.chat,
            UserInput {
                extra_sources: Vec::new(),
                composer: Some(composer),
                prompt: prompt.into(),
                files,
            },
        )
        .await
    }

    /// Standalone API messages have no draft to consume.
    pub async fn send_remote_message(
        &self,
        chat_id: ChatId,
        prompt: String,
        files: Vec<Attachment>,
    ) -> AppResult<RunId> {
        self.send_direct(
            chat_id,
            UserInput {
                extra_sources: Vec::new(),
                composer: None,
                prompt,
                files,
            },
        )
        .await
    }

    async fn send_direct(&self, chat_id: ChatId, input: UserInput) -> AppResult<RunId> {
        validate_attachments(&input.files)?;
        let mut state = self.state.lock().await;
        if state.active.contains_key(&chat_id) {
            return Err(busy());
        }
        let chat = self.get_chat(chat_id).await?;
        let agent = self.get_agent(chat.agent_id).await?;
        self.start(&mut state, agent, chat, input, MessageOrigin::Direct, 0)
            .await?
            .ok_or_else(|| AppError::Storage("direct message was not inserted".into()))
    }

    pub async fn rerun_from_agent(
        &self,
        agent_id: AgentId,
        chat_id: Option<ChatId>,
    ) -> AppResult<RunId> {
        let mut state = self.state.lock().await;
        let chat = match chat_id {
            Some(id) => self.get_chat(id).await?,
            None => self
                .repo
                .latest_chat(agent_id)
                .await?
                .ok_or_else(|| AppError::Validation("No chat to replay".into()))?,
        };
        if chat.agent_id != agent_id {
            return Err(AppError::Validation("Chat belongs to another agent".into()));
        }
        if state.active.contains_key(&chat.id) {
            return Err(busy());
        }
        let agent = self.get_agent(agent_id).await?;
        let input = self
            .repo
            .replay_input(chat.id)
            .await?
            .ok_or_else(|| AppError::Validation("No user message to replay".into()))?;
        validate_attachments(&input.files)?;
        // Replay is a new local turn. Preserve the original delivery key and any draft.
        let user = UserInput {
            extra_sources: Vec::new(),
            composer: None,
            prompt: input.text,
            files: input.files,
        };
        self.start(&mut state, agent, chat, user, MessageOrigin::Direct, 0)
            .await?
            .ok_or_else(|| AppError::Storage("Replay not inserted".into()))
    }

    pub async fn cancel_run(&self, chat_id: ChatId) -> AppResult<()> {
        let state = self.state.lock().await;
        let run = state
            .active
            .get(&chat_id)
            .ok_or_else(|| AppError::NotFound("active run".into()))?;
        run.cancel.cancel();
        tracing::info!(run_id = %run.run_id, "Cancellation requested");
        Ok(())
    }

    // The lock covers admission through registration. No provider future is
    // polled under this lock, so different chats may stream concurrently.
    pub(super) async fn start(
        &self,
        state: &mut State,
        mut agent: AgentConfig,
        chat: ChatThread,
        user: UserInput,
        origin: MessageOrigin,
        hop: u8,
    ) -> AppResult<Option<RunId>> {
        if state.active.contains_key(&chat.id) {
            return Err(busy());
        }
        if user.files.is_empty() || !user.prompt.trim().is_empty() {
            validate_text(&user.prompt)?;
        }
        crate::catalog::require_connection(&agent)?;
        agent.selected_model = self.repo.chat_model(chat.id).await?;
        if agent.auth_mode.channel() == core_domain::AuthChannel::ApiKey
            && agent.selected_model.is_none()
        {
            return Err(AppError::Validation(
                "Choose an API model before sending".into(),
            ));
        }
        if agent.auth_mode.channel() == core_domain::AuthChannel::OAuth
            && agent.selected_model.is_none()
        {
            return Err(AppError::Validation(
                "Use Login or Refresh Models and choose a model before sending.".into(),
            ));
        }
        if agent.auth_mode.channel() == core_domain::AuthChannel::ApiKey {
            self.check_budget(chat.id, true).await?;
        }
        let provider = self.provider(&agent).await?;
        if !provider.supports_images() && user.files.iter().any(|f| f.body.image().is_some()) {
            return Err(AppError::Validation("This desktop connection accepts text and documents only. Choose an image-capable connection to send pictures.".into()));
        }
        let records: Vec<_> = user
            .files
            .iter()
            .map(|file| storage::AttachmentRecord {
                preview: &file.preview,
                image: file.body.image().map(AsRef::as_ref),
                text: file.body.text(),
                original: file.body.original(),
            })
            .collect();
        let input = ChatMessage {
            id: MessageId(Uuid::now_v7()),
            chat_id: chat.id,
            role: MessageRole::User,
            content: user.prompt.to_owned(),
            model_used: None,
            origin,
            created_at: now_ms()?,
        };
        if !self
            .commit_composer(&input, &records, user.composer, &user.extra_sources)
            .await?
        {
            return Ok(None);
        }

        let run_id = RunId(Uuid::now_v7());
        let cancel = CancellationToken::new();
        state.active.insert(
            chat.id,
            ActiveRun {
                incoming: match origin {
                    MessageOrigin::Direct => None,
                    MessageOrigin::Forwarded { source_edge_id, .. } => Some(source_edge_id),
                },
                queue: Default::default(),
                agent: agent.id,
                workspace: agent.workspace_id,
                run_id,
                cancel: cancel.clone(),
            },
        );
        state.workers += 1;
        let job = Job {
            reply_id: MessageId(Uuid::now_v7()),
            input_id: input.id,
            run_id,
            agent,
            chat,
            input: user,
            hop,
            cancel,
            provider,
        };
        self.emit(Event::MessageCommitted {
            run_id,
            message: Arc::new(input),
        });
        self.transition(job.agent.id, job.chat.id, run_id, RunState::Streaming);
        self.spawn(job);
        Ok(Some(run_id))
    }

    fn transition(&self, agent_id: AgentId, chat_id: ChatId, run_id: RunId, state: RunState) {
        match &state {
            RunState::Failed { .. } => tracing::error!(%run_id, "Generation failed"),
            RunState::Cancelled => tracing::info!(%run_id, "Generation cancelled"),
            RunState::Completed => tracing::info!(%run_id, "Generation committed"),
            _ => tracing::info!(%run_id, "Generation started"),
        }
        self.emit(Event::RunStateChanged {
            agent_id,
            chat_id,
            run_id,
            state,
        });
    }

    fn spawn(&self, job: Job) {
        let engine = self.clone();
        tokio::spawn(async move {
            engine.execute(job).await;
            engine.state.lock().await.workers -= 1;
            engine.changed.notify_waiters();
        });
    }

    async fn execute(&self, mut job: Job) {
        let result = self.generate(&mut job).await;
        // The same lock orders cancellation and commit: once the commit wins,
        // cancel_run can no longer report that it stopped this generation.
        let mut state = self.state.lock().await;
        let reply = match result {
            Ok(_) if job.cancel.is_cancelled() => Err(AppError::Cancelled),
            Ok((output, passed)) => self.commit(&job, output).await.map(|m| (m, passed)),
            Err(error) => Err(error),
        };
        let finished = state.active.remove(&job.chat.id);
        let terminal = match &reply {
            Ok((_, true)) => RunState::Completed,
            Ok((_, false)) => RunState::Failed {
                message: "Verification failed. Automatic forwarding stopped.".into(),
            },
            Err(AppError::Cancelled) => RunState::Cancelled,
            Err(error) => RunState::Failed {
                message: safe_failure(error).into(),
            },
        };
        state.last.insert(job.agent.id, terminal.to_owned());
        self.transition(job.agent.id, job.chat.id, job.run_id, terminal);
        if let Some(run) = finished {
            self.resume_queue(&mut state, job.chat.id, run.queue).await;
        }
        if let Ok((message, true)) = reply {
            let auto = self
                .routes(&mut state, job.agent.id, &message, job.hop)
                .await;
            drop(state);
            self.dispatch_auto(message.id, auto, job.hop).await;
        }
    }

    async fn commit(&self, job: &Job, output: StreamOutput) -> AppResult<Arc<ChatMessage>> {
        self.emit(Event::RunProgress {
            chat_id: job.chat.id,
            run_id: job.run_id,
            stage: providers::ReplyStage::Saving,
        });
        validate_text(&output.full_text)?;
        let message = ChatMessage {
            id: job.reply_id,
            chat_id: job.chat.id,
            role: MessageRole::Assistant,
            content: output.full_text,
            model_used: job.agent.selected_model.to_owned(),
            origin: MessageOrigin::Direct,
            created_at: now_ms()?,
        };
        let receipt = match &job.agent.auth_mode {
            _ if job.agent.verification_gate.is_some() => None,
            core_domain::AuthMode::ApiKey { secret_key_name } => Some((
                core_domain::ApiServiceId::from_key(secret_key_name)?,
                output
                    .api_usage
                    .unwrap_or_else(core_domain::ApiUsage::unreported),
            )),
            _ => None,
        };
        if !self
            .repo
            .commit_message(&message, &[], None, receipt)
            .await?
        {
            return Err(AppError::Storage("assistant reply was not inserted".into()));
        }
        let message = Arc::new(message);
        self.emit(Event::MessageCommitted {
            run_id: job.run_id,
            message: Arc::clone(&message),
        });
        Ok(message)
    }

    async fn generate(&self, job: &mut Job) -> AppResult<(StreamOutput, bool)> {
        use crate::verify::Verdict;
        let mut correction = None;
        let mut attempt = 0;
        loop {
            let output = self.stream(job, correction.take()).await?;
            let Some(gate) = &job.agent.verification_gate else {
                return Ok((output, true));
            };
            // Charge each attempt before any potentially long Inbox wait, even if cancelled.
            if let core_domain::AuthMode::ApiKey { secret_key_name } = &job.agent.auth_mode {
                self.repo
                    .record_gate_usage(
                        job.chat.id,
                        now_ms()?,
                        core_domain::ApiServiceId::from_key(secret_key_name)?,
                        output
                            .api_usage
                            .unwrap_or_else(core_domain::ApiUsage::unreported),
                        job.reply_id,
                        attempt,
                    )
                    .await?;
                self.emit(Event::ApiSpendChanged);
            }
            let verdict = self
                .verify(
                    &job.agent,
                    job.chat.id,
                    job.run_id,
                    &output.full_text,
                    &job.cancel,
                )
                .await?;
            let passed = matches!(verdict, Verdict::Pass);
            self.emit(Event::VerificationFinished {
                chat_id: job.chat.id,
                run_id: job.run_id,
                attempt,
                passed,
                summary: verdict.summary().into(),
            });
            if !matches!(verdict, Verdict::Retry(_)) || attempt >= gate.max_retries.min(2) {
                return Ok((output, passed));
            }
            if job.agent.auth_mode.channel() == core_domain::AuthChannel::ApiKey {
                if let Err(e) = self.check_budget(job.chat.id, true).await {
                    if matches!(&e,AppError::Validation(msg) if msg==crate::api::LIMIT) {
                        return Ok((output, false));
                    }
                    return Err(e);
                }
            }
            let detail = if core_domain::contains_credentials(verdict.summary()) {
                "Check the required output format."
            } else {
                verdict.summary()
            };
            let note=format!("Verification failed. Correct the previous answer and return the complete result. {detail}");
            correction = Some((output.full_text, note));
            attempt += 1;
        }
    }

    async fn stream(
        &self,
        job: &mut Job,
        correction: Option<(String, String)>,
    ) -> AppResult<StreamOutput> {
        if job.cancel.is_cancelled() {
            return Err(AppError::Cancelled);
        }
        let (tx, mut rx) = mpsc::channel(CHANNEL_SIZE);
        let mut request = ChatRequest::new(job.input.prompt.to_owned());
        let context = tokio::select! {
            biased;
            _=job.cancel.cancelled()=>return Err(AppError::Cancelled),
            result=self.knowledge_context(job.agent.id,&request.prompt,job.cancel.clone())=>result?,
        };
        request.prompt.insert_str(0, &context);
        request.attach(&job.input.files);
        let channel = job.agent.auth_mode.channel();
        let settings = self.load_settings().await?;
        request.history = self
            .replay(
                &job.chat,
                &job.agent,
                job.input_id,
                job.run_id,
                settings.compaction,
                &job.cancel,
            )
            .await?;
        let rules = settings.global_instructions;
        let skills = tokio::select! {
        _=job.cancel.cancelled()=>return Err(AppError::Cancelled),
        r=self.prepare_tools(&job.agent,job.chat.id,job.run_id,job.cancel.clone(),&mut request)=>r?
        };
        let memory = self.memory_prefix(job.agent.workspace_id).await?;
        let system = [
            rules.as_str(),
            memory.as_str(),
            skills.as_str(),
            job.agent.system_prompt.as_str(),
        ]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        request.system_prompt = (!system.is_empty()).then_some(system);
        if channel != core_domain::AuthChannel::ApiKey {
            request.external_thread_id = job.chat.external_thread_id.to_owned();
        }
        if let Some((mut previous, note)) = correction {
            if request.external_thread_id.is_none() {
                previous.truncate(previous.floor_char_boundary(64 * 1024));
                let previous = previous
                    .lines()
                    .filter(|line| !core_domain::contains_credentials(line))
                    .collect::<Vec<_>>()
                    .join("\n");
                request
                    .history
                    .push((std::mem::replace(&mut request.prompt, note), previous));
            } else {
                request.prompt = note;
            }
        }
        // Auto-compaction can itself have reached the budget since admission.
        if channel == core_domain::AuthChannel::ApiKey {
            self.check_budget(job.chat.id, false).await?;
        }
        request.model = job.agent.selected_model.to_owned();
        request.events = Some(tx);
        self.emit(Event::RunProgress {
            chat_id: job.chat.id,
            run_id: job.run_id,
            stage: providers::ReplyStage::Connecting,
        });
        let mut stream = job.provider.stream_reply(request, job.cancel.clone());
        let grace = async {
            job.cancel.cancelled().await;
            tokio::time::sleep(CANCEL_GRACE).await;
        };
        tokio::pin!(grace);
        let mut failure = None;
        let result = loop {
            tokio::select! {
                result = &mut stream => break result,
                Some(chunk) = rx.recv() => {
                    if failure.is_none() {
                        if let Err(error) = self.chunk(job.run_id, &mut job.chat, chunk).await {
                            job.cancel.cancel();
                            failure = Some(error);
                        }
                    }
                }
                _ = &mut grace => break Err(AppError::Cancelled),
            }
        };
        // A provider may return immediately after sending its last batch.
        // Drain buffered events without waiting for retained sender clones.
        rx.close();
        if let Some(error) = failure {
            return Err(error);
        }
        while let Ok(chunk) = rx.try_recv() {
            self.chunk(job.run_id, &mut job.chat, chunk).await?;
        }
        let output = result?;
        if let Some(id) = &output.external_thread_id {
            self.bind(&mut job.chat, id).await?;
        }
        Ok(output)
    }

    async fn chunk(
        &self,
        run_id: RunId,
        chat: &mut ChatThread,
        chunk: StreamChunk,
    ) -> AppResult<()> {
        match chunk {
            StreamChunk::Progress { stage } => self.emit(Event::RunProgress {
                chat_id: chat.id,
                run_id,
                stage,
            }),
            StreamChunk::ExternalThreadBound { external_thread_id } => {
                self.bind(chat, &external_thread_id).await?
            }
            StreamChunk::Delta { text } => self.emit(Event::MessageDelta {
                run_id,
                chat_id: chat.id,
                text: text.into(),
            }),
            StreamChunk::Done { .. } => {} // Only StreamOutput authorizes the commit.
        }
        Ok(())
    }

    async fn bind(&self, chat: &mut ChatThread, id: &str) -> AppResult<()> {
        validate_text(id)?;
        match chat.external_thread_id.as_deref() {
            Some(old) if old == id => return Ok(()),
            Some(_) => return Err(AppError::Provider("unexpected thread change".into())),
            None => {}
        }
        let _guard = self.state.lock().await;
        // Preserve a rename that happened during generation.
        let mut latest = self.get_chat(chat.id).await?;
        latest.external_thread_id = Some(id.to_owned());
        self.repo.update_chat(&latest).await?;
        *chat = latest;
        self.emit(Event::Updated(Entity::Chat(chat.id)));
        Ok(())
    }
}

fn safe_failure(error: &AppError) -> &'static str {
    match error {
        AppError::Attachment(reason) => reason,
        AppError::Provider(reason) if reason == "API rate limit or quota exceeded" => {
            "API rate limit or quota exceeded"
        }
        AppError::Auth(_) => "Authentication required",
        AppError::Storage(_) | AppError::NotFound(_) => "Failed to persist conversation",
        AppError::Validation(s) if s == crate::api::LIMIT => crate::api::LIMIT,
        AppError::Validation(_) => "Invalid request or response",
        _ => "Generation failed",
    }
}

// Imported branches can start or end mid-turn. Preserve their visible roles.
// In subsequent local runs only completed turns are eligible for replay.
const HISTORY_BYTES: usize = 256 * 1024;

pub(super) fn prepare_history(
    mut messages: Vec<ChatMessage>,
    imported: usize,
    current: Option<MessageId>,
    documents: Vec<(MessageId, String, String)>,
) -> Vec<ChatMessage> {
    use std::collections::HashMap;
    let mut excerpts: HashMap<MessageId, Vec<_>> = HashMap::new();
    for (id, name, text) in documents {
        excerpts.entry(id).or_default().push((name, text));
    }
    // Keep imported roles, but omit failed, cancelled and in-flight local requests
    // from both the summary input and the context meter.
    let local = messages.split_off(imported.min(messages.len()));
    let mut pending = None;
    for m in local.into_iter().filter(|m| Some(m.id) != current) {
        match m.role {
            MessageRole::User => pending = Some(m),
            MessageRole::Assistant => {
                if let Some(user) = pending.take() {
                    messages.extend([user, m]);
                }
            }
            _ => {}
        }
    }
    for message in messages.iter_mut().filter(|m| m.role == MessageRole::User) {
        if let Some(files) = excerpts.remove(&message.id) {
            for (name, text) in files {
                ChatRequest::append_document(&mut message.content, &name, &text);
            }
        }
    }
    messages
}

pub(super) fn history(messages: Vec<ChatMessage>, imported: usize) -> Vec<(String, String)> {
    const IMPORT_BUDGET: usize = 128 * 1024;
    let mut turns = Vec::new();
    let mut pending = None;
    let mut messages = messages.into_iter();
    let mut archive: Vec<_> = messages.by_ref().take(imported).collect();
    let mut remaining = IMPORT_BUDGET;
    for message in archive.iter_mut().rev() {
        let content = &mut message.content;
        if remaining == 0 {
            content.clear();
            continue;
        }
        if content.len() > remaining {
            let start = content.ceil_char_boundary(content.len() - remaining);
            content.drain(..start);
        }
        remaining -= content.len();
    }
    for message in archive.into_iter().filter(|m| !m.content.is_empty()) {
        match message.role {
            MessageRole::User => {
                if let Some(previous) = pending.replace(message.content) {
                    turns.push((previous, String::new()));
                }
            }
            MessageRole::Assistant => {
                turns.push((pending.take().unwrap_or_default(), message.content))
            }
            _ => {}
        }
    }
    if let Some(last) = pending.take() {
        turns.push((last, String::new()));
    }
    // prepare_history leaves only complete local pairs after the imported prefix.
    while let (Some(q), Some(a)) = (messages.next(), messages.next()) {
        turns.push((q.content, a.content));
    }
    let mut remaining = HISTORY_BYTES;
    let mut keep = turns.len();
    for (question, answer) in turns.iter_mut().rev() {
        let bytes = question.len().saturating_add(answer.len());
        if bytes > remaining {
            if remaining == HISTORY_BYTES {
                // Keep both sides of an oversized newest turn at valid UTF-8 boundaries.
                let q_limit = question
                    .len()
                    .min(remaining - answer.len().min(remaining / 2));
                let a_limit = remaining - q_limit;
                question.drain(..question.ceil_char_boundary(question.len() - q_limit));
                answer.drain(..answer.ceil_char_boundary(answer.len().saturating_sub(a_limit)));
                keep -= 1;
            }
            break;
        }
        remaining -= bytes;
        keep -= 1;
    }
    turns.split_off(keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_excludes_the_current_id_even_when_it_is_not_last() {
        let message = |id, role, content: &str| ChatMessage {
            id: MessageId(Uuid::from_u128(id)),
            chat_id: ChatId(Uuid::nil()),
            role,
            content: content.into(),
            model_used: None,
            origin: MessageOrigin::Direct,
            created_at: 1,
        };
        let messages = vec![
            message(1, MessageRole::User, "previous"),
            message(2, MessageRole::User, "current"),
            message(3, MessageRole::Assistant, "reply"),
        ];
        let current = messages[1].id;
        assert_eq!(
            history(prepare_history(messages, 0, Some(current), Vec::new()), 0),
            vec![("previous".into(), "reply".into())]
        );
    }
}
