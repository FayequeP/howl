pub mod contract;

use crate::uia::contract::{ChangeKind, Snapshot, UiEvent};
use contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route};

pub struct FixtureExecutor(pub Snapshot);

impl ActionExecutor for FixtureExecutor {
    fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        if action.target.snapshot != self.0.version
            || !self
                .0
                .elements
                .iter()
                .any(|element| element.reference == action.target)
        {
            return Err(ActionError::StaleTarget);
        }
        let kind = match action.operation {
            Operation::Invoke => ChangeKind::Invoked,
            Operation::SetValue(_) => ChangeKind::ValueChanged,
            Operation::Toggle => ChangeKind::StateChanged,
            Operation::Select => ChangeKind::SelectionChanged,
            Operation::Scroll { .. } => ChangeKind::Scrolled,
        };
        Ok(Receipt {
            expected: UiEvent {
                source: action.target,
                kind,
            },
        })
    }
}
