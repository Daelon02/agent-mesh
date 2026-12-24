//! SQLite persistence and OS-backed credential storage for Agent Mesh.

mod codec;
mod repository;
mod secrets;
mod sqlite;

pub use repository::MeshRepository;
pub use secrets::{InMemorySecretStore, KeyringSecretStore, SecretStore};
pub use sqlite::SqliteRepository;
