pub mod contract;
pub mod desktop;
pub mod gesture;
pub mod input;
mod messages;
pub mod open;
pub mod stops;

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

/// Carried in `dwExtraInfo` by every keyboard and mouse event the action layer synthesizes,
/// so a low-level hook (`KBDLLHOOKSTRUCT` or `MSLLHOOKSTRUCT`) can tell it from the user's
/// input. The value spells "ZIPL" and fits a 32-bit `usize`.
pub const SYNTHETIC_INPUT_TAG: usize = 0x5A49_504C;

/// True for an input event's `dwExtraInfo` that Howl's action layer sent.
pub fn is_synthetic_input(extra_info: usize) -> bool {
    extra_info == SYNTHETIC_INPUT_TAG
}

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
            return Err(ActionError::Refused);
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
        Operation::Invoke | Operation::DoubleClick => ChangeKind::Invoked,
        Operation::Focus => ChangeKind::FocusChanged,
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
