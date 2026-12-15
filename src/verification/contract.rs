use crate::{actions::contract::Receipt, uia::contract::UiEvents};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verification {
    Verified,
    Unknown,
}

pub trait Verifier {
    fn verify(
        &mut self,
        receipt: Receipt,
        events: &mut dyn UiEvents,
        timeout: Duration,
    ) -> Verification;
}
