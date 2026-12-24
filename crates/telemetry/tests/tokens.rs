use core_domain::AppResult;
use telemetry::{init, read_log_tail};

#[test]
fn keeps_token_counts_and_cancellation_but_redacts_credentials() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let guards = init(dir.path())?;
    tracing::info!("used 1200 tokens");
    tracing::info!("cancellation token");
    tracing::info!("access_token=secret");
    drop(guards);

    let lines = read_log_tail(dir.path(), "info", 3)?;
    assert_eq!(lines.len(), 3);
    assert!(lines[0].ends_with("used 1200 tokens"));
    assert!(lines[1].ends_with("cancellation token"));
    assert!(lines[2].ends_with("[redacted]"));
    assert!(!lines[2].contains("secret"));
    Ok(())
}
