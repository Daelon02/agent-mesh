use std::fs;

use core_domain::{AppError, AppResult};
use telemetry::{init, read_log_tail};
use tracing::{debug, error, info, trace, warn};

#[test]
fn routes_only_exact_levels_and_excludes_sensitive_fields() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("logs");
    let guards = init(&path)?;
    {
        let _span = tracing::info_span!("request", cookie = "private-span").entered();
        trace!("trace-event");
        debug!("debug-event");
        info!(token = "private-token", "info-event");
        info!("task-completed");
        warn!(api_key = "private-key", "warn-event");
        error!(cookie = "private-cookie", "error-event");
        error!("Authorization: Bearer private-value");
        error!("rejected {}", "sk-private-value");
    }
    drop(guards);

    assert_eq!(fs::read_dir(&path)?.count(), 3);
    for (name, level, expected) in [
        ("info.log", "INFO", &["info-event", "task-completed"][..]),
        ("warning.log", "WARN", &["warn-event"][..]),
        (
            "error.log",
            "ERROR",
            &["error-event", "[redacted]", "[redacted]"][..],
        ),
    ] {
        let text = fs::read_to_string(path.join(name))?;
        assert!(!text.contains("private-"));
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), expected.len());
        for (line, message) in lines.iter().zip(expected) {
            assert_eq!(line.split_whitespace().nth(1), Some(level));
            assert!(
                line.ends_with(message),
                "unexpected event in {name}: {line}"
            );
        }
        assert_eq!(read_log_tail(&path, name, 10)?, lines);
    }
    Ok(())
}

#[test]
fn invalid_log_directory_returns_io_error() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("file");
    fs::write(&file, "existing file")?;
    assert!(matches!(init(&file), Err(AppError::Io(_))));
    assert_eq!(fs::read_to_string(file)?, "existing file");
    Ok(())
}

#[test]
fn tail_handles_limits_crlf_and_multibyte_lines_across_blocks() -> AppResult<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path();
    assert!(read_log_tail(path, "info", 10)?.is_empty());
    fs::write(path.join("info.log"), "first\r\n\r\nостанній\r\n")?;
    assert!(read_log_tail(path, "info", 0)?.is_empty());
    assert_eq!(read_log_tail(path, "info", 2)?, ["", "останній"]);
    assert_eq!(
        read_log_tail(path, "info.log", usize::MAX)?,
        ["first", "", "останній"]
    );
    let long = "ї".repeat(9000);
    fs::write(path.join("warning.log"), format!("old\n{long}\nend"))?;
    assert_eq!(read_log_tail(path, "warning", 2)?, [long.as_str(), "end"]);
    assert!(matches!(
        read_log_tail(path, "../info.log", 1),
        Err(AppError::Validation(_))
    ));
    Ok(())
}
