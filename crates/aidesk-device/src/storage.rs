mod file;
use crate::Session;
pub use file::{FileSessionStore, private_temp_file};
use std::{collections::HashMap, sync::Mutex};

fn scope_key(scope: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(scope.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("Credential store is unavailable")]
    Unavailable,
    #[error("Stored session data is invalid")]
    InvalidData,
}

/// Scope is the canonical server origin. Implementations must keep scopes separate.
pub trait SessionStore: Send + Sync + 'static {
    fn load(&self, scope: &str) -> Result<Option<Session>, StorageError>;
    fn save(&self, scope: &str, session: &Session) -> Result<(), StorageError>;
    fn clear(&self, scope: &str) -> Result<(), StorageError>;
}

#[derive(Default)]
pub struct MemorySessionStore(Mutex<HashMap<String, Session>>);

impl SessionStore for MemorySessionStore {
    fn load(&self, scope: &str) -> Result<Option<Session>, StorageError> {
        Ok(self
            .0
            .lock()
            .map_err(|_| StorageError::Unavailable)?
            .get(scope)
            .cloned())
    }
    fn save(&self, scope: &str, session: &Session) -> Result<(), StorageError> {
        self.0
            .lock()
            .map_err(|_| StorageError::Unavailable)?
            .insert(scope.into(), session.clone());
        Ok(())
    }
    fn clear(&self, scope: &str) -> Result<(), StorageError> {
        self.0
            .lock()
            .map_err(|_| StorageError::Unavailable)?
            .remove(scope);
        Ok(())
    }
}

#[cfg(all(
    feature = "native-keyring",
    any(target_os = "macos", windows, target_os = "linux")
))]
mod native {
    use super::*;

    #[derive(Default)]
    pub struct KeyringSessionStore;

    fn entry(scope: &str) -> Result<keyring::Entry, StorageError> {
        let key = scope_key(scope);
        keyring::Entry::new("AIDeskRuntime.Auth.v1", &key).map_err(|_| StorageError::Unavailable)
    }

    impl SessionStore for KeyringSessionStore {
        fn load(&self, scope: &str) -> Result<Option<Session>, StorageError> {
            match entry(scope)?.get_password() {
                Ok(value) => serde_json::from_str(&value)
                    .map(Some)
                    .map_err(|_| StorageError::InvalidData),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(_) => Err(StorageError::Unavailable),
            }
        }
        fn save(&self, scope: &str, session: &Session) -> Result<(), StorageError> {
            let value = serde_json::to_string(session).map_err(|_| StorageError::InvalidData)?;
            entry(scope)?
                .set_password(&value)
                .map_err(|_| StorageError::Unavailable)
        }
        fn clear(&self, scope: &str) -> Result<(), StorageError> {
            match entry(scope)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(_) => Err(StorageError::Unavailable),
            }
        }
    }
}

#[cfg(all(
    feature = "native-keyring",
    any(target_os = "macos", windows, target_os = "linux")
))]
pub use native::KeyringSessionStore;
