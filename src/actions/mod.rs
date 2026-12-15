pub mod contract;
pub mod desktop;

#[cfg(windows)]
#[allow(unsafe_code)]
mod native;
#[cfg(windows)]
pub use native::{NativeDesktop, NativeExecutor};

use crate::uia::{
    FixtureEventSink,
    contract::{ChangeKind, Snapshot, UiEvent},
};
use contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route};
use unicode_general_category::{GeneralCategory, get_general_category};

pub(crate) fn spoken_append_needs_separator(text: &str) -> bool {
    text.starts_with(is_letter_or_digit)
}

fn is_letter_or_digit(character: char) -> bool {
    matches!(
        get_general_category(character),
        GeneralCategory::UppercaseLetter
            | GeneralCategory::LowercaseLetter
            | GeneralCategory::TitlecaseLetter
            | GeneralCategory::ModifierLetter
            | GeneralCategory::OtherLetter
            | GeneralCategory::DecimalNumber
    )
}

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
    fn is_simulated(&self) -> bool {
        true
    }

    fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        if matches!(action.operation, Operation::Explorer(_)) {
            return Err(ActionError::Unavailable);
        }
        if action.target.snapshot != self.snapshot.version
            || !self
                .snapshot
                .elements
                .iter()
                .any(|element| element.reference == action.target)
        {
            return Err(ActionError::StaleTarget);
        }
        let receipt = receipt_for(action);
        self.events.emit(receipt.expected);
        Ok(receipt)
    }
}

fn receipt_for(action: &Action) -> Receipt {
    let kind = match action.operation {
        Operation::Invoke => ChangeKind::Invoked,
        Operation::SetValue(_) | Operation::Append(_) | Operation::AppendSpoken(_) => {
            ChangeKind::ValueChanged
        }
        Operation::Toggle => ChangeKind::StateChanged,
        Operation::Select => ChangeKind::SelectionChanged,
        Operation::Scroll { .. } => ChangeKind::Scrolled,
        Operation::Explorer(_) => ChangeKind::StructureChanged,
    };
    Receipt {
        expected: UiEvent {
            source: action.target,
            kind,
        },
    }
}
