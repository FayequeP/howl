pub mod contract;

use crate::uia::{
    FixtureEventSink,
    contract::{ChangeKind, Snapshot, UiEvent},
};
use contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route};

pub struct FixtureExecutor {
    snapshot: Snapshot,
    events: FixtureEventSink,
}

impl FixtureExecutor {
    pub fn new(snapshot: Snapshot, events: FixtureEventSink) -> Self {
        Self { snapshot, events }
    }
}

impl ActionExecutor for FixtureExecutor {
    fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        if action.target.snapshot != self.snapshot.version
            || !self
                .snapshot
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
        let expected = UiEvent {
            source: action.target,
            kind,
        };
        self.events.emit(expected);
        Ok(Receipt { expected })
    }
}
