pub mod contract;

use crate::{actions::contract::Route, commands::contract::Resolution, safety::contract::Decision};
use contract::{Engine, StepOutcome};
use std::time::Duration;

impl Engine<'_> {
    pub fn run_step(&mut self, command: &str, timeout: Duration) -> StepOutcome {
        let snapshot = self.reader.snapshot();
        let proposal = match self.commands.resolve(command, &snapshot) {
            Resolution::Action(proposal) => proposal,
            Resolution::Unmatched => return StepOutcome::Unmatched,
            Resolution::Ambiguous => return StepOutcome::Ambiguous,
        };
        match self.safety.assess(&proposal) {
            Decision::Allow => {}
            Decision::Confirm(impact) => return StepOutcome::NeedsConfirmation(impact),
            Decision::Block => return StepOutcome::Blocked,
        }

        self.events.discard_pending();
        let receipt = match self
            .actions
            .execute(&proposal.action, Route::BackgroundOnly)
        {
            Ok(receipt) => receipt,
            Err(error) => return StepOutcome::ActionFailed(error),
        };
        StepOutcome::Completed(self.verifier.verify(receipt, self.events, timeout))
    }
}
