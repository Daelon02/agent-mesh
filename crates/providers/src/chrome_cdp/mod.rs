//! Chrome session automation. Authentication is manual in an isolated profile.
//! Only the tab created for a given operation is evaluated and closed.

mod client;
mod config;
mod discovery;

use core_domain::{AppError, AppResult, AuthChannel, ModelDescriptor, ModelId, ProviderKind};
use serde::Deserialize;
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::time::{sleep, timeout, Instant};

use crate::{cancellable, failure, CancellationToken, ChatRequest, StreamOutput};
use client::{Browser, Tab};
use config::Selectors;
pub use discovery::ChromeDiscovery;

const POLL: Duration = Duration::from_millis(200);
const READY_TIMEOUT: Duration = Duration::from_secs(18);
const GENERATION_TIMEOUT: Duration = Duration::from_secs(600);
const QUIET: Duration = Duration::from_secs(2);

pub(crate) struct WebSession {
    chrome: ChromeDiscovery,
    kind: ProviderKind,
}

#[derive(Deserialize)]
struct OptionItem {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Snapshot {
    thread: Option<String>,
    change: Change,
    streaming: bool,
    finished: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Delta(String),
    Replacement(String),
}

impl WebSession {
    pub(crate) fn new(app_data: &Path, kind: ProviderKind, name: &str) -> AppResult<Self> {
        Ok(Self {
            chrome: ChromeDiscovery::new(app_data, kind, name)?,
            kind,
        })
    }

    pub(crate) async fn open_login_browser(&self) -> AppResult<()> {
        self.chrome.open_login_browser().await
    }

    async fn connect(&self) -> AppResult<(Selectors, Browser)> {
        let selectors = Selectors::load(&self.chrome.app_data, self.chrome.host).await?;
        let browser = Browser::discover(&self.chrome.checked_profile().await?).await?;
        Ok((selectors, browser))
    }

    pub(crate) async fn probe(&self) -> AppResult<()> {
        let (s, browser) = self.connect().await?;
        let mut tab = browser.open(&s.home).await?;
        let result = ready(&mut tab, &s, None).await;
        browser.close(&tab.close_url).await;
        result
    }

    pub(crate) async fn models(&self) -> AppResult<Vec<ModelDescriptor>> {
        let (s, browser) = self.connect().await?;
        let mut tab = browser.open(&s.home).await?;
        let result = async {
            ready(&mut tab, &s, None).await?;
            let items: Vec<OptionItem> = tab
                .evaluate(json!({"action":"models","selectors":s}))
                .await?;
            if items.is_empty() {
                return Err(failure("empty subscription model picker"));
            }
            Ok(items
                .into_iter()
                .map(|item| ModelDescriptor {
                    provider_kind: self.kind,
                    auth_channel: AuthChannel::WebSubscription,
                    model_id: ModelId(item.id),
                    display_name: item.name,
                    tier_hint: None,
                })
                .collect())
        }
        .await;
        browser.close(&tab.close_url).await;
        result
    }

    pub(crate) async fn reply(
        &self,
        request: &ChatRequest,
        cancel: &CancellationToken,
    ) -> AppResult<StreamOutput> {
        let (s, browser) = cancellable(cancel, self.connect()).await?;
        // Do not drop the target-creation request mid-flight. Its ID is needed
        // to close our tab even if cancellation races with Chrome's response.
        let mut tab = match browser
            .open(&s.page(request.external_thread_id.as_deref())?)
            .await
        {
            Err(_) if cancel.is_cancelled() => return Err(AppError::Cancelled),
            result => result?,
        };
        let result = cancellable(cancel, async {
            ready(&mut tab, &s, request.external_thread_id.as_deref()).await?;
            timeout(GENERATION_TIMEOUT, generate(&mut tab, &s, request))
                .await
                .map_err(|_| failure("browser generation timed out"))?
        })
        .await;
        if result.is_err() {
            let _ = timeout(
                Duration::from_secs(2),
                tab.evaluate::<bool>(json!({"action":"stop","selectors":s})),
            )
            .await;
        }
        browser.close(&tab.close_url).await;
        result
    }
}

async fn ready(tab: &mut Tab, s: &Selectors, thread: Option<&str>) -> AppResult<()> {
    timeout(READY_TIMEOUT, async {
        loop {
            let status = tab
                .evaluate::<String>(json!({"action":"ready","selectors":s,"thread":thread}))
                .await;
            match status {
                Ok(status) if status == "ready" => return Ok(()),
                Ok(status) if status == "loading" => {}
                // The initial about:blank JS context can disappear during navigation.
                Err(AppError::Provider(reason)) if reason == "CDP command failed" => {}
                Err(error) => return Err(error),
                _ => return Err(failure("invalid browser readiness state")),
            }
            sleep(POLL).await;
        }
    })
    .await
    .map_err(|_| failure("provider page not ready, check login and selectors"))?
}

async fn generate(tab: &mut Tab, s: &Selectors, request: &ChatRequest) -> AppResult<StreamOutput> {
    let submitted: bool = tab
        .evaluate(
            json!({"action":"submit","selectors":s,"thread":request.external_thread_id,
        "model":request.model,"prompt":request.combined_prompt(),"images":request.images}),
        )
        .await?;
    if !submitted {
        return Err(failure("prompt was not submitted"));
    }

    let mut output = StreamOutput::start(request);
    let mut last_change = Instant::now();
    let mut observed_stream = false;
    loop {
        sleep(POLL).await;
        let snapshot: Snapshot = tab
            .evaluate(json!({"action":"snapshot","selectors":s,
            "thread":output.external_thread_id}))
            .await?;
        if let Some(id) = snapshot.thread {
            output.bind(request, id).await?;
        }
        observed_stream |= snapshot.streaming;
        // DOM renderers can rewrite earlier markdown. Never append a duplicate
        // prefix to the live feed. Done always carries the authoritative text.
        match snapshot.change {
            Change::Delta(text) if !text.is_empty() => {
                last_change = Instant::now();
                output.delta(request, text).await?;
            }
            Change::Replacement(text) => {
                last_change = Instant::now();
                output.full_text = text;
            }
            Change::Delta(_) => {}
        }
        if !snapshot.streaming
            && !output.full_text.is_empty()
            && (snapshot.finished || (observed_stream && last_change.elapsed() >= QUIET))
        {
            return output.finish(request).await;
        }
    }
}
