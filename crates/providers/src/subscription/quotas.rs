use super::process::{usable, Pipe};
use crate::{failure, usage::Usage};
use core_domain::AppResult;
use serde_json::{json, Value};
use std::{env, path::PathBuf, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

pub(crate) async fn agy_usage(mut command: Command) -> AppResult<Usage> {
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = timeout(
        Duration::from_secs(20),
        command
            .arg("usage")
            .env("NO_COLOR", "1")
            .stdout(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| failure("Usage check timed out"))??;
    if !output.status.success() || output.stdout.len() > 256 * 1024 {
        return Err(failure("Antigravity usage unavailable"));
    }
    Usage::agy(&output.stdout)
}

async fn executable() -> AppResult<PathBuf> {
    let file = format!("codex{}", env::consts::EXE_SUFFIX);
    let mut candidates = Vec::new();
    if let Some(path) = env::var_os("AGENT_MESH_CODEX_PATH") {
        candidates.push(PathBuf::from(path));
    } else {
        #[cfg(windows)]
        if let Some(dir) = env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(dir)
                    .join("Programs/OpenAI/Codex/bin")
                    .join(&file),
            );
        }
        if let Some(path) = env::var_os("PATH") {
            candidates.extend(env::split_paths(&path).map(|p| p.join(&file)));
        }
    }
    for path in candidates {
        if usable(&path).await {
            return Ok(path);
        }
    }
    Err(failure("Codex not installed"))
}

async fn call(pipe: &mut Pipe, id: u8, method: &str, params: Value) -> AppResult<Value> {
    pipe.send(json!({"id":id,"method":method,"params":params}))
        .await?;
    loop {
        let reply = pipe.read().await?;
        if reply["id"] == id {
            return reply
                .get("result")
                .cloned()
                .ok_or_else(|| failure("Codex usage unavailable"));
        }
    }
}

/// Read the separate Codex account's limits. No system keyring reads,
/// sign-in, token exchange, thread creation or generation from Agent Mesh.
pub async fn codex_usage() -> AppResult<Usage> {
    timeout(Duration::from_secs(40), read_codex())
        .await
        .map_err(|_| failure("Codex quota check timed out"))?
}

async fn read_codex() -> AppResult<Usage> {
    let mut cmd = Command::new(executable().await?);
    cmd.arg("app-server")
        .kill_on_drop(true)
        .stderr(Stdio::null())
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut pipe = Pipe::spawn(&mut cmd)?;
    let info =
        json!({"name":"agent_mesh","title":"Agent Mesh","version":env!("CARGO_PKG_VERSION")});
    call(&mut pipe, 1, "initialize", json!({"clientInfo":info})).await?;
    pipe.send(json!({"method":"initialized"})).await?;
    let params = json!({"excludeResetCreditDetails": true});
    let data = call(&mut pipe, 2, "account/rateLimits/read", params).await?;
    pipe.stop().await;
    Ok(Usage::from_json(&data))
}

// Explicitly opt in only on a workstation with a signed-in Codex client.
#[cfg(all(test, feature = "usage-smoke"))]
#[tokio::test]
async fn reads_installed_codex_limits() -> AppResult<()> {
    let report = codex_usage().await?;
    assert!(!report.limits.is_empty());
    Ok(())
}
