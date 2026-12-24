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

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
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

    #[cfg(windows)]
    pub(super) struct Raw;
    #[cfg(not(windows))]
    type Raw = KeyringSecretStore;

    impl SecretStore for Raw {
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

#[cfg(windows)]
impl SecretStore for KeyringSecretStore {
    fn set_secret(&self, name: &str, value: &str) -> AppResult<()> {
        large::write(&native::Raw, name, value)
    }
    fn get_secret(&self, name: &str) -> AppResult<String> {
        large::read(&native::Raw, name)
    }
    fn delete_secret(&self, name: &str) -> AppResult<()> {
        large::remove(&native::Raw, name)
    }
}

// Windows stores passwords as UTF-16 with a per-entry byte limit. Publish a
// new generation only after all its parts have been written to the keyring.
#[cfg(any(windows, test))]
mod large {
    use super::*;
    use uuid::Uuid;
    const PREFIX: &str = "agent-mesh-parts:";
    const SIZE: usize = 600;
    const MAX_PARTS: usize = 256;

    fn parts(name: &str, s: &str) -> Vec<String> {
        let Some((generation, count)) = s.strip_prefix(PREFIX).and_then(|v| v.split_once(':'))
        else {
            return Vec::new();
        };
        let (Ok(generation), Ok(count)) = (Uuid::parse_str(generation), count.parse::<usize>())
        else {
            return Vec::new();
        };
        (0..count.min(MAX_PARTS))
            .map(|i| format!("{name}/{generation}/{i}"))
            .collect()
    }
    fn clean(store: &dyn SecretStore, keys: &[String]) -> AppResult<()> {
        let mut result = Ok(());
        for key in keys {
            match store.delete_secret(key) {
                Ok(()) | Err(AppError::NotFound(_)) => {}
                Err(e) => result = Err(e),
            }
        }
        result
    }
    pub fn write(store: &dyn SecretStore, name: &str, value: &str) -> AppResult<()> {
        check_name(name)?;
        let old = match store.get_secret(name) {
            Ok(s) => parts(name, &s),
            Err(AppError::NotFound(_)) => Vec::new(),
            Err(e) => return Err(e),
        };
        if value.encode_utf16().count() <= 1200 && !value.starts_with(PREFIX) {
            store.set_secret(name, value)?;
        } else {
            let chars: Vec<_> = value.chars().collect();
            let count = chars.len().div_ceil(SIZE);
            if count > MAX_PARTS {
                return Err(AppError::SecretStore("Credential too large".into()));
            }
            let marker = format!("{PREFIX}{}:{count}", Uuid::new_v4());
            let keys = parts(name, &marker);
            let result = keys
                .iter()
                .zip(chars.chunks(SIZE))
                .try_for_each(|(k, chunk)| store.set_secret(k, &chunk.iter().collect::<String>()))
                .and_then(|()| store.set_secret(name, &marker));
            if let Err(e) = result {
                let _ = clean(store, &keys);
                return Err(e);
            }
        }
        clean(store, &old)
    }
    pub fn read(store: &dyn SecretStore, name: &str) -> AppResult<String> {
        let value = store.get_secret(name)?;
        let keys = parts(name, &value);
        if keys.is_empty() {
            return Ok(value);
        }
        keys.iter().map(|k| store.get_secret(k)).collect()
    }
    pub fn remove(store: &dyn SecretStore, name: &str) -> AppResult<()> {
        let keys = parts(name, &store.get_secret(name)?);
        clean(store, &keys)?;
        store.delete_secret(name)
    }
    #[test]
    fn large_value_rotation_and_removal() -> AppResult<()> {
        let store = InMemorySecretStore::default();
        for s in ["🦀".repeat(2400), "short".into(), "x".repeat(5000)] {
            write(&store, "entry", &s)?;
            assert_eq!(read(&store, "entry")?, s);
            let count = parts("entry", &store.get_secret("entry")?).len() + 1;
            assert_eq!(store.lock("entry")?.len(), count);
        }
        remove(&store, "entry")?;
        assert!(store.lock("entry")?.is_empty());
        Ok(())
    }
}

// Never silently fall back to keyring's mock backend on unsupported systems.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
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

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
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
