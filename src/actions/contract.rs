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
    Unavailable,
}

pub trait ActionExecutor {
    /// True only for an executor with no effects outside an in-memory fixture.
    fn is_simulated(&self) -> bool {
        false
    }

    /// Reject stale references. A receipt describes evidence to wait for, not a success claim.
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError>;
}
