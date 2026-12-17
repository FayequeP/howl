use crate::uia::contract::{ElementRef, UiEvent};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Invoke,
    SetValue(String),
    Append(String),
    AppendSpoken(String),
    Toggle,
    Select,
    Scroll { lines: i32 },
    Explorer(ExplorerCommand),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplorerCommand {
    CreateFolder(String),
    Rename { item: String, name: String },
    Move { item: String, folder: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub target: ElementRef,
    pub operation: Operation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    BackgroundOnly,
    /// The executor must acquire a bounded foreground lease before using it.
    ForegroundAllowed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub expected: UiEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    StaleTarget,
    /// Nothing was sent.
    Unavailable,
    /// The action has no UI Automation pattern to run it in the background, and the
    /// route does not allow the pointer, keyboard focus or clipboard.
    NeedsForeground,
    /// Windows took only part of the input, so some of it may have reached the window.
    Interrupted,
}

impl ActionError {
    /// How sending `total` input events ended when Windows accepted `accepted` of them.
    pub fn from_sent(accepted: usize, total: usize) -> Result<(), ActionError> {
        match accepted {
            _ if accepted == total => Ok(()),
            0 => Err(ActionError::Unavailable),
            _ => Err(ActionError::Interrupted),
        }
    }
}

pub trait ActionExecutor {
    /// True only for an executor with no effects outside an in-memory fixture.
    fn is_simulated(&self) -> bool {
        false
    }

    /// Reject stale references. A receipt describes evidence to wait for, not a success claim.
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_windows_took_none_of_sent_nothing_and_some_of_may_have_arrived() {
        assert_eq!(ActionError::from_sent(4, 4), Ok(()));
        assert_eq!(ActionError::from_sent(0, 4), Err(ActionError::Unavailable));
        assert_eq!(ActionError::from_sent(3, 4), Err(ActionError::Interrupted));
    }
}
