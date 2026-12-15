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
            let event = events.next_event(remaining);
            if start.elapsed() >= timeout {
                return Verification::Unknown;
            }
            match event {
                Some(event) if event == receipt.expected => return Verification::Verified,
                Some(_) => {}
                None => return Verification::Unknown,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::contract::{ChangeKind, ElementRef, UiEvent};

    #[test]
    fn rejects_matching_evidence_returned_after_the_deadline() {
        struct SlowEvents(UiEvent);

        impl UiEvents for SlowEvents {
            fn discard_pending(&mut self) {}

            fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
                std::thread::sleep(timeout + Duration::from_millis(10));
                Some(self.0)
            }
        }

        let expected = UiEvent {
            source: ElementRef { id: 1, snapshot: 1 },
            kind: ChangeKind::Invoked,
        };
        assert_eq!(
            EventVerifier.verify(
                Receipt { expected },
                &mut SlowEvents(expected),
                Duration::from_millis(20),
            ),
            Verification::Unknown
        );
    }
}
