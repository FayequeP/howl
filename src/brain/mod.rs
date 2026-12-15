pub mod contract;

use crate::actions::contract::Action;
use contract::{Brain, BrainMode, DecisionContext};

pub struct DisabledBrain;

impl Brain for DisabledBrain {
    fn mode(&self) -> BrainMode {
        BrainMode::Disabled
    }

    fn suggest(&mut self, _context: DecisionContext<'_>) -> Option<Action> {
        None
    }
}
