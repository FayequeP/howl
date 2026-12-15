pub mod contract;

use crate::{actions::contract::Receipt, uia::contract::UiEvents};
use contract::{Verification, Verifier};
use std::time::{Duration, Instant};

pub struct EventVerifier;

impl Verifier for EventVerifier {
    fn verify(
        &mut self,
        receipt: Receipt,
        events: &mut dyn UiEvents,
        timeout: Duration,
    ) -> Verification {
        let start = Instant::now();
        loop {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Verification::Unknown;
            }
            match events.next_event(remaining) {
                Some(event) if event == receipt.expected => return Verification::Verified,
                Some(_) => {}
                None => return Verification::Unknown,
            }
        }
    }
}
