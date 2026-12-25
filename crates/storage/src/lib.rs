//! SQLite persistence and OS-backed credential storage for Agent Mesh.

mod codec;
pub mod history;
mod repository;
mod secrets;
mod sqlite;
pub use sqlite::knowledge::{KnowledgeRepository, VectorRow};

pub use repository::{AttachmentRecord, MeshRepository, MessageLink};
pub use secrets::{InMemorySecretStore, KeyringSecretStore, SecretStore};
pub use sqlite::api::ApiServiceRepository;
pub use sqlite::plugins::PluginRepository;
pub use sqlite::SqliteRepository;
