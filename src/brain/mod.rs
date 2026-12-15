pub mod contract;
mod credentials;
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
