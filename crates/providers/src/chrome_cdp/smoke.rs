//! Optional local-browser test. Never connects to a subscribed account.
use super::*;
use crate::chrome_cdp::{config::Selectors, ChromeDiscovery};
use std::process::Stdio;
use tokio::{process::Command, time::sleep};
use url::Url;

#[tokio::test]
async fn isolated_chrome_exercises_real_dom_and_cdp() -> AppResult<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("test profile");
    let fixture = root.path().join("local.html");
    fs::write(&fixture, r#"<!doctype html><meta charset="utf-8">
      <button data-testid="model-switcher-dropdown-button" onclick="models.hidden=false">Models</button>
      <div id="models" hidden>
        <button role="menuitemradio" data-model-id="a">Alpha</button>
        <button role="menuitemradio" data-model-id="b" onclick="document.title='B'">Beta</button>
        <button role="menuitemradio" data-model-id="c" disabled>Locked</button>
      </div>
      <div data-message-author-role="assistant">old</div>
      <div id="prompt-textarea" contenteditable="true"></div>
      <button data-testid="send-button" onclick="send()">Send</button>
      <button data-testid="stop-button" id="halt" hidden onclick="this.hidden=true">Stop</button>
      <script>
        document.getElementById("prompt-textarea").addEventListener("paste", e => {
          const [file] = e.clipboardData.files;
          if (file?.type === "image/png" && file.size === 8) {
            const remove = document.createElement("button");
            remove.dataset.testid = "remove-file";
            remove.innerText = "Remove attachment";
            document.body.append(remove);
            e.preventDefault();
          }
        });
        function send() {
          const reply = document.createElement("div");
          reply.dataset.messageAuthorRole = "assistant";
          reply.textContent = document.title + ":" + document.getElementById("prompt-textarea").innerText;
          document.body.append(reply);
          halt.hidden=false;
        }
      </script>"#).await?;
    let mut child = Command::new(ChromeDiscovery::find()?)
        .args([
            "--headless=new",
            "--disable-background-networking",
            "--disable-sync",
            "--no-first-run",
            "--no-default-browser-check",
            "--remote-debugging-address=127.0.0.1",
            "--remote-debugging-port=0",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let browser = timeout(Duration::from_secs(15), async {
        loop {
            if child.try_wait()?.is_some() {
                return Err(failure("test Chrome exited"));
            }
            if let Ok(browser) = Browser::discover(&profile).await {
                return Ok(browser);
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| failure("test Chrome did not start"))??;
    let mut s = Selectors::load(root.path(), "chatgpt.com").await?;
    s.home = Url::from_file_path(fixture)
        .map_err(|_| failure("invalid local test URL"))?
        .into();
    let mut tab = browser.open(&s.home).await?;
    crate::chrome_cdp::ready(&mut tab, &s, None).await?;
    let items: Vec<Value> = tab
        .evaluate(json!({"action":"models","selectors":s}))
        .await?;
    assert_eq!(
        items,
        [
            json!({"id":"a","name":"Alpha"}),
            json!({"id":"b","name":"Beta"})
        ]
    );
    let prompt = "Привіт <b>test</b> '\"";
    let sent: bool = tab
        .evaluate(
            json!({"action":"submit","selectors":s,"model":"b","thread":null,"prompt":prompt,
                "images":[{"media_type":"image/png","data":"iVBORw0KGgo="}]}),
        )
        .await?;
    assert!(sent);
    let result: Value = tab
        .evaluate(json!({"action":"snapshot","selectors":s}))
        .await?;
    assert_eq!(result["change"]["delta"], format!("B:{prompt}"));
    assert_eq!(result["streaming"], true);
    let _: bool = tab.evaluate(json!({"action":"stop","selectors":s})).await?;
    let stopped: Value = tab
        .evaluate(json!({"action":"snapshot","selectors":s}))
        .await?;
    assert_eq!(stopped["streaming"], false);
    assert_eq!(stopped["change"]["delta"], "");
    let _ = timeout(DISCOVERY_TIMEOUT, tab.rpc("Browser.close", json!({}))).await;
    timeout(DISCOVERY_TIMEOUT, child.wait())
        .await
        .map_err(|_| failure("test Chrome did not exit"))??;
    Ok(())
}
