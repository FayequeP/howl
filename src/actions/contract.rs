use crate::uia::contract::{ElementRef, UiEvent};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Invoke,
    /// A double click on an element, to open it.
    DoubleClick,
    /// Put the keyboard focus on an element.
    Focus,
    SetValue(String),
    Append(String),
    AppendSpoken(String),
    Toggle,
    Select,
    Scroll {
        lines: i32,
    },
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
    /// Try [`Route::BackgroundOnly`] first, and fall back to
    /// [`Route::ForegroundAllowed`] only when the background route cannot carry the
    /// action, or must not because the target commits its text on focus loss, after
    /// telling the user. The instruction loop resolves it: an executor never sees it.
    BackgroundFirst,
    /// The executor must acquire a bounded foreground lease before using it.
    ForegroundAllowed,
    /// As [`Route::ForegroundAllowed`], and text is typed in front one character at a
    /// time instead of set through UI Automation, for apps that ignore a set value. The
    /// user turns it on; it is never the default.
    Drive,
}

impl Route {
    /// Whether the executor may bring the window forward and send real input.
    pub fn allows_foreground(self) -> bool {
        self != Route::BackgroundOnly
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub expected: UiEvent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    StaleTarget,
    /// Nothing was sent: the route could not carry the action, so another route might.
    Unavailable,
    /// Nothing was sent, and no route would change that: the control is disabled, the
    /// operation does not fit it, or a read it needs failed.
    Refused,
    /// Nothing was sent: no UI Automation pattern or window message carries the
    /// action, and the route does not allow the pointer, keyboard, focus or clipboard.
    NoFocusSafeWay,
    /// Windows took only part of the input, so some of it may have reached the window.
    Interrupted,
}

/// What a person is told when Howl can't act without taking over the screen.
pub const NO_FOCUS_SAFE_WAY: &str = "Howl can't do this here without taking over your screen.";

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

    /// Whether acting on `target` must take the user's screen even when a background
    /// pattern could carry it: the app commits what it was given only when the focus
    /// moves (a WPF or WinForms binding), or that cannot be shown not to be the case.
    /// Asked only by the no-focus-first route, never by a plain background or Drive one.
    fn must_take_screen(&mut self, _target: ElementRef) -> bool {
        false
    }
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
