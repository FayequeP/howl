pub mod contract;
mod credentials;
pub mod models;
mod providers;
mod siwc;
mod transport;

use crate::actions::contract::Action;
use contract::{Brain, BrainMode, DecisionContext};
pub use credentials::CredentialStore;
pub use providers::{ByokProvider, LocalProvider, ProviderBrain, ProviderConfig};
pub use siwc::{ChatGptAccount, ChatGptModel, ChatGptSignIn};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrainError {
    InvalidConfig,
    InvalidInput,
    InvalidResponse,
    MissingCredential,
    CredentialStore,
    HttpStatus(u16),
    Transport,
    SignInFailed,
    SignInCancelled,
    SignInRequired,
    SignInExpired,
    PlanPermissionRequired,
    RevocationUnconfirmed,
}

pub struct DisabledBrain;

impl Brain for DisabledBrain {
    fn mode(&self) -> BrainMode {
        BrainMode::Disabled
    }

    fn suggest(&mut self, _context: DecisionContext<'_>) -> Option<Action> {
        None
    }
}

/// Serializes tests that use the process-wide ChatGPT session lock.
#[cfg(all(test, not(windows)))]
pub(crate) fn test_serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
