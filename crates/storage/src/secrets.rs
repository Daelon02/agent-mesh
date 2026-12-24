use core_domain::{AppError, AppResult};
use std::{collections::HashMap, sync::Mutex};

/// Synchronous OS calls. Async consumers should use a blocking worker.
/// Missing credentials return NotFound, including on deletion.
pub trait SecretStore: Send + Sync {
    fn set_secret(&self, name: &str, value: &str) -> AppResult<()>;
    fn get_secret(&self, name: &str) -> AppResult<String>;
    fn delete_secret(&self, name: &str) -> AppResult<()>;
}

fn check_name(name: &str) -> AppResult<()> {
    if name.trim().is_empty() || name.contains(char::is_control) {
        return Err(AppError::SecretStore("invalid credential name".into()));
    }
    Ok(())
}

fn missing() -> AppError {
    AppError::NotFound("credential".into())
}

#[derive(Default)]
pub struct KeyringSecretStore;

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::*;
    const SERVICE: &str = "agent-mesh";

    fn failure(error: keyring::Error) -> AppError {
        // Backend errors may contain credential data. Do not format them.
        match error {
            keyring::Error::NoEntry => missing(),
            keyring::Error::NoStorageAccess(_) => {
                AppError::SecretStore("keyring access denied".into())
            }
            _ => AppError::SecretStore("OS keyring operation failed".into()),
        }
    }

    fn entry(name: &str) -> AppResult<keyring::Entry> {
        check_name(name)?;
        keyring::Entry::new(SERVICE, name).map_err(failure)
    }

    impl SecretStore for KeyringSecretStore {
        fn set_secret(&self, name: &str, value: &str) -> AppResult<()> {
            entry(name)?.set_password(value).map_err(failure)
        }

        fn get_secret(&self, name: &str) -> AppResult<String> {
            entry(name)?.get_password().map_err(failure)
        }

        fn delete_secret(&self, name: &str) -> AppResult<()> {
            entry(name)?.delete_credential().map_err(failure)
        }
    }
}

// Never silently fall back to keyring's mock backend on unsupported systems.
#[cfg(not(any(windows, target_os = "macos")))]
impl SecretStore for KeyringSecretStore {
    fn set_secret(&self, _: &str, _: &str) -> AppResult<()> {
        unsupported()
    }
    fn get_secret(&self, _: &str) -> AppResult<String> {
        unsupported()
    }
    fn delete_secret(&self, _: &str) -> AppResult<()> {
        unsupported()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn unsupported<T>() -> AppResult<T> {
    Err(AppError::SecretStore(
        "native keyring unavailable on this platform".into(),
    ))
}

#[derive(Default)]
pub struct InMemorySecretStore {
    values: Mutex<HashMap<String, String>>,
}

impl InMemorySecretStore {
    fn lock(&self, name: &str) -> AppResult<std::sync::MutexGuard<'_, HashMap<String, String>>> {
        check_name(name)?;
        self.values
            .lock()
            .map_err(|_| AppError::SecretStore("credential lock poisoned".into()))
    }
}

impl SecretStore for InMemorySecretStore {
    fn set_secret(&self, name: &str, value: &str) -> AppResult<()> {
        self.lock(name)?.insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn get_secret(&self, name: &str) -> AppResult<String> {
        self.lock(name)?.get(name).cloned().ok_or_else(missing)
    }

    fn delete_secret(&self, name: &str) -> AppResult<()> {
        self.lock(name)?
            .remove(name)
            .map(|_| ())
            .ok_or_else(missing)
    }
}
