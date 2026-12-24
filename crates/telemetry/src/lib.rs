//! Non-blocking, level-separated application logs.
//! Use non-sensitive event messages. Never interpolate credentials into a message.

mod daily;
mod tail;

use std::{fmt::Debug, fs, path::Path};

use core_domain::{AppError, AppResult};
use tracing::{field::Field, Level, Subscriber};
use tracing_appender::non_blocking::{NonBlocking, WorkerGuard};
use tracing_subscriber::{
    field::RecordFields,
    filter::filter_fn,
    fmt::{self, format::Writer, FormatFields},
    layer::SubscriberExt,
    registry::LookupSpan,
    Layer,
};

use daily::DailyFile;
pub use tail::read_log_tail;

const INFO_LOG: &str = "info.log";
const WARNING_LOG: &str = "warning.log";
const ERROR_LOG: &str = "error.log";

/// Keep alive until all producers have stopped. Dropping drains the worker queues.
#[must_use = "dropping the guards shuts down the logging workers"]
pub struct LogGuards {
    _workers: [WorkerGuard; 3],
}

/// Install once per process. Each process should own its log directory.
pub fn init(log_dir: &Path) -> AppResult<LogGuards> {
    fs::create_dir_all(log_dir)?;
    let info = DailyFile::open(log_dir.join(INFO_LOG))?;
    let warning = DailyFile::open(log_dir.join(WARNING_LOG))?;
    let error = DailyFile::open(log_dir.join(ERROR_LOG))?;
    let (info, info_guard) = tracing_appender::non_blocking(info);
    let (warning, warning_guard) = tracing_appender::non_blocking(warning);
    let (error, error_guard) = tracing_appender::non_blocking(error);

    let subscriber = tracing_subscriber::registry()
        .with(log_layer(info, Level::INFO))
        .with(log_layer(warning, Level::WARN))
        .with(log_layer(error, Level::ERROR));
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|err| AppError::Telemetry(err.to_string()))?;

    Ok(LogGuards {
        _workers: [info_guard, warning_guard, error_guard],
    })
}

fn log_layer<S>(writer: NonBlocking, level: Level) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fmt::layer()
        .with_ansi(false)
        .with_writer(writer)
        .fmt_fields(MessageOnly)
        .with_filter(filter_fn(move |meta| {
            meta.is_event() && *meta.level() == level
        }))
}

// Ignore all structured payloads (including headers, cookies and span fields).
struct MessageOnly;

impl<'a> FormatFields<'a> for MessageOnly {
    fn format_fields<R: RecordFields>(
        &self,
        mut writer: Writer<'a>,
        fields: R,
    ) -> std::fmt::Result {
        let mut message = String::new();
        fields.record(&mut |field: &Field, value: &dyn Debug| {
            if field.name() == "message" {
                message = format!("{value:?}");
            }
        });
        const SENSITIVE: &[&str] = &[
            "authorization",
            "bearer ",
            "access_token",
            "refresh_token",
            "auth_token",
            "bearer_token",
            "token=",
            "token:",
            "session_token",
            "cookie",
            "api_key",
            "api-key",
            "api key",
            "apikey",
        ];
        let lower = message.to_ascii_lowercase();
        let contains_key = lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|word| word.starts_with("sk-") || word.starts_with("aiza"));
        if contains_key || SENSITIVE.iter().any(|marker| lower.contains(marker)) {
            return writer.write_str("[redacted]");
        }
        writer.write_str(&message.replace(char::is_control, " "))
    }
}
