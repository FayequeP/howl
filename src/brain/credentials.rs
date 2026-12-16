#[cfg(windows)]
mod windows;

#[cfg(not(windows))]
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use super::{BrainError, ByokProvider};

/// Windows uses the current user's Credential Manager. Elsewhere the store is
/// shared by clones and lasts only for the lifetime of those clones.
#[derive(Clone, Default)]
pub struct CredentialStore {
    #[cfg(not(windows))]
    entries: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    #[cfg(not(windows))]
    unreadable: bool,
}

impl CredentialStore {
    /// A store whose every read fails, as a damaged Credential Manager entry
    /// would. For tests; it exists only off Windows.
    #[cfg(not(windows))]
    pub fn unreadable() -> Self {
        Self {
            unreadable: true,
            ..Self::default()
        }
    }

    pub fn set_api_key(&self, provider: ByokProvider, key: &str) -> Result<(), BrainError> {
        if key.is_empty() || key.len() > 2560 || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(BrainError::InvalidConfig);
        }
        self.put(provider.credential_name(), key.as_bytes())
    }

    pub fn remove_api_key(&self, provider: ByokProvider) -> Result<(), BrainError> {
        self.remove(provider.credential_name())
    }

    /// Moves sign-ins and keys saved under `legacy_prefix`, such as the app's former
    /// name, to the current names; returns how many legacy entries it found.
    pub fn adopt_legacy_entries(&self, legacy_prefix: &str) -> Result<usize, BrainError> {
        #[cfg(windows)]
        return windows::adopt(legacy_prefix);
        #[cfg(not(windows))]
        {
            let _ = legacy_prefix;
            Ok(0)
        }
    }

    pub(super) fn api_key(&self, provider: ByokProvider) -> Result<String, BrainError> {
        String::from_utf8(
            self.get(provider.credential_name())?
                .ok_or(BrainError::MissingCredential)?,
        )
        .map_err(|_| BrainError::CredentialStore)
    }

    pub(super) fn get(&self, name: &str) -> Result<Option<Vec<u8>>, BrainError> {
        #[cfg(windows)]
        return windows::get(name);
        #[cfg(not(windows))]
        if self.unreadable {
            return Err(BrainError::CredentialStore);
        }
        #[cfg(not(windows))]
        Ok(self
            .entries
            .lock()
            .map_err(|_| BrainError::CredentialStore)?
            .get(name)
            .cloned())
    }

    pub(super) fn remove(&self, name: &str) -> Result<(), BrainError> {
        #[cfg(windows)]
        return windows::remove(name);
        #[cfg(not(windows))]
        {
            self.entries
                .lock()
                .map_err(|_| BrainError::CredentialStore)?
                .remove(name);
            Ok(())
        }
    }

    pub(super) fn put(&self, name: &str, value: &[u8]) -> Result<(), BrainError> {
        #[cfg(windows)]
        return windows::put(name, value);
        #[cfg(not(windows))]
        {
            self.entries
                .lock()
                .map_err(|_| BrainError::CredentialStore)?
                .insert(name.into(), value.to_vec());
            Ok(())
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn fallback_is_shared_by_clones_and_isolated_by_provider_and_store() {
        let store = CredentialStore::default();
        let clone = store.clone();
        store.set_api_key(ByokProvider::OpenAi, "fake-key").unwrap();
        assert_eq!(clone.api_key(ByokProvider::OpenAi).unwrap(), "fake-key");
        for result in [
            clone.api_key(ByokProvider::Gemini),
            CredentialStore::default().api_key(ByokProvider::OpenAi),
        ] {
            assert_eq!(result, Err(BrainError::MissingCredential));
        }
        clone.remove_api_key(ByokProvider::OpenAi).unwrap();
        assert_eq!(
            store.api_key(ByokProvider::OpenAi),
            Err(BrainError::MissingCredential)
        );
    }
}
