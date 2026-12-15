mod cdp;
pub mod contract;
mod driver;
mod json;
mod profile;
mod ws;

pub use driver::CdpBrowser;
pub use profile::CdpConfig;

use crate::{
    actions::contract::{Action, ActionError, ActionExecutor, Receipt, Route},
    uia::{
        FixtureUi,
        contract::{Snapshot, UiEvent, UiEvents, UiReader},
    },
};
use contract::{Browser, BrowserDriver, BrowserUnavailable};
use std::time::Duration;

#[derive(Default)]
pub struct NoBrowser(FixtureUi);

impl BrowserDriver for NoBrowser {
    fn connect_agent_profile(&mut self, _browser: Browser) -> Result<(), BrowserUnavailable> {
        Err(BrowserUnavailable)
    }
}

impl UiReader for NoBrowser {
    fn snapshot(&mut self) -> Snapshot {
        self.0.snapshot()
    }
}

impl UiEvents for NoBrowser {
    fn discard_pending(&mut self) {}

    fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
        None
    }
}

impl ActionExecutor for NoBrowser {
    fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        Err(ActionError::Unavailable)
    }
}
