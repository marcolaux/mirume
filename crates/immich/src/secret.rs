//! API key storage outside SQLite (`KeyringSecretStore` and `MemorySecretStore`).
//!
//! API keys are never persisted in `library.sqlite`. Production code uses the
//! OS keychain via `keyring` under service `"wtf.laux.mirume.immich"`; tests use
//! [`MemorySecretStore`] so `cargo test` never triggers interactive macOS
//! Keychain dialogs.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::error::{ImmichError, Result};

/// Keychain service identifier matching Swift Mirume's bundle namespace.
pub const KEYRING_SERVICE: &str = "wtf.laux.mirume.immich";

/// Abstract secret storage for per-server Immich API keys.
pub trait SecretStore: Send + Sync {
    fn get_api_key(&self, server_id: &str) -> Result<Option<String>>;
    fn set_api_key(&self, server_id: &str, api_key: &str) -> Result<()>;
    fn delete_api_key(&self, server_id: &str) -> Result<()>;
}

/// OS keychain-backed [`SecretStore`] using `keyring::Entry::new("wtf.laux.mirume.immich", server_id)`.
#[derive(Clone, Debug)]
pub struct KeyringSecretStore {
    service: String,
}

impl Default for KeyringSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyringSecretStore {
    pub fn new() -> Self {
        Self { service: KEYRING_SERVICE.to_owned() }
    }

    pub fn with_service(service: impl Into<String>) -> Self {
        Self { service: service.into() }
    }

    fn entry(&self, server_id: &str) -> Result<keyring::Entry> {
        if server_id.trim().is_empty() {
            return Err(ImmichError::InvalidArgument("server_id must not be empty".into()));
        }
        keyring::Entry::new(&self.service, server_id).map_err(|e| ImmichError::Secret(e.to_string()))
    }
}

impl SecretStore for KeyringSecretStore {
    fn get_api_key(&self, server_id: &str) -> Result<Option<String>> {
        let entry = self.entry(server_id)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(ImmichError::Secret(e.to_string())),
        }
    }

    fn set_api_key(&self, server_id: &str, api_key: &str) -> Result<()> {
        let entry = self.entry(server_id)?;
        entry.set_password(api_key).map_err(|e| ImmichError::Secret(e.to_string()))
    }

    fn delete_api_key(&self, server_id: &str) -> Result<()> {
        let entry = self.entry(server_id)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(ImmichError::Secret(e.to_string())),
        }
    }
}

/// Deterministic in-memory [`SecretStore`] for unit/integration tests and headless runs.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    entries: RwLock<HashMap<String, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for MemorySecretStore {
    fn get_api_key(&self, server_id: &str) -> Result<Option<String>> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        Ok(guard.get(server_id).cloned())
    }

    fn set_api_key(&self, server_id: &str, api_key: &str) -> Result<()> {
        if server_id.trim().is_empty() {
            return Err(ImmichError::InvalidArgument("server_id must not be empty".into()));
        }
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        guard.insert(server_id.to_owned(), api_key.to_owned());
        Ok(())
    }

    fn delete_api_key(&self, server_id: &str) -> Result<()> {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        guard.remove(server_id);
        Ok(())
    }
}
