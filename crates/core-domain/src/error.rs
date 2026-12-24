use thiserror::Error;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("invalid input: {0}")]
    Validation(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("telemetry error: {0}")]
    Telemetry(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("graph error: {0}")]
    Graph(String),
    #[error("secret store error: {0}")]
    SecretStore(String),
    #[error("authentication error: {0}")]
    Auth(String),
    #[error("provider error: {0}")]
    Provider(String),
    #[error("remote control: {0}")]
    RemoteControl(String),
    #[error("{0}")]
    Attachment(&'static str),
    #[error("operation cancelled")]
    Cancelled,
    #[error("Draft changed on another device.")]
    DraftConflict,
}
