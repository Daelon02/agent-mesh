use core_domain::{AppError, AppResult};
use storage::{InMemorySecretStore, SecretStore};

#[test]
fn memory_store_is_isolated_and_supports_replacement() -> AppResult<()> {
    let store: Box<dyn SecretStore> = Box::new(InMemorySecretStore::default());
    let name = "fixture";
    assert!(matches!(store.get_secret(name), Err(AppError::NotFound(_))));
    store.set_secret(name, "one")?;
    assert_eq!(store.get_secret(name)?, "one");
    store.set_secret(name, "two")?;
    assert_eq!(store.get_secret(name)?, "two");
    assert!(matches!(
        InMemorySecretStore::default().get_secret(name),
        Err(AppError::NotFound(_))
    ));
    store.delete_secret(name)?;
    assert!(matches!(store.get_secret(name), Err(AppError::NotFound(_))));
    assert!(matches!(
        store.set_secret("", "invalid"),
        Err(AppError::SecretStore(_))
    ));
    Ok(())
}
