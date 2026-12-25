pub mod contract;

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod file_save;

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) mod native;
#[cfg(windows)]
pub use native::{NativeUi, NativeUiEvents};

use contract::{ElementRef, Snapshot, TreeQuality, UiEvent, UiEvents, UiReader};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

/// A field's value as a controls table may show it: \`read\` runs only for a field known
/// not to be a password field. A password field shows as empty; a field whose kind is
/// unknown, or whose read fails, is `None`, not empty.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn shown_value(
    is_password: Option<bool>,
    read: impl FnOnce() -> Option<String>,
) -> Option<String> {
    match is_password {
        Some(true) => Some(String::new()),
        Some(false) => read(),
        None => None,
    }
}

/// Whether the control with keyboard focus is a password field, as far as a click in the
/// bound window may trust it. UI Automation's focus is the whole desktop's, so it counts
/// only while that window is in front and the focused control belongs to its process,
/// as for a menu's paste; otherwise it is unknown.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn focus_in_window(
    in_front: bool,
    focus_process: Option<u32>,
    window_process: Option<u32>,
    is_password: impl FnOnce() -> Option<bool>,
) -> Option<bool> {
    (in_front && focus_process.is_some() && focus_process == window_process)
        .then(is_password)
        .flatten()
}

#[derive(Clone)]
pub struct FixtureEventSink(Rc<RefCell<VecDeque<UiEvent>>>);

impl FixtureEventSink {
    pub fn emit(&self, event: UiEvent) {
        self.0.borrow_mut().push_back(event);
    }
}

pub struct FixtureUi {
    snapshot: Snapshot,
    events: FixtureEventSink,
}

impl FixtureUi {
    pub fn new(snapshot: Snapshot, events: impl IntoIterator<Item = UiEvent>) -> Self {
        Self {
            snapshot,
            events: FixtureEventSink(Rc::new(RefCell::new(events.into_iter().collect()))),
        }
    }

    pub fn event_sink(&self) -> FixtureEventSink {
        self.events.clone()
    }
}

impl Default for FixtureUi {
    fn default() -> Self {
        Self::new(
            Snapshot {
                version: 0,
                quality: TreeQuality::Unavailable,
                elements: Vec::new(),
            },
            [],
        )
    }
}

impl UiReader for FixtureUi {
    fn snapshot(&mut self) -> Snapshot {
        self.snapshot.clone()
    }

    /// A fixture's fields hold no text.
    fn value(&mut self, element: ElementRef) -> Option<String> {
        self.snapshot
            .elements
            .iter()
            .any(|known| known.reference == element)
            .then(String::new)
    }
}

impl UiEvents for FixtureUi {
    fn discard_pending(&mut self) {
        self.events.0.borrow_mut().clear();
    }

    fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
        self.events.0.borrow_mut().pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::{focus_in_window, shown_value};
    use std::cell::Cell;

    #[test]
    fn password_values_are_blank_and_never_read() {
        for is_password in [Some(true), None] {
            let read = Cell::new(false);
            let shown = shown_value(is_password, || {
                read.set(true);
                Some("hunter2".into())
            });
            let blank = (is_password == Some(true)).then(String::new);
            assert_eq!(
                shown, blank,
                "{is_password:?}: a field of unknown kind is unreadable, not empty"
            );
            assert!(!read.get(), "{is_password:?} read the value");
        }
        assert_eq!(
            shown_value(Some(false), || Some("Notes".into())).as_deref(),
            Some("Notes")
        );
        assert_eq!(
            shown_value(Some(false), || None),
            None,
            "a failed read is not an empty field"
        );
    }

    #[test]
    fn focus_outside_the_bound_window_is_unknown_not_a_plain_field() {
        let plain = || Some(false);
        // Another window is in front, such as Howl's own command box.
        assert_eq!(focus_in_window(false, Some(7), Some(7), plain), None);
        // The focused control belongs to another process.
        assert_eq!(focus_in_window(true, Some(9), Some(7), plain), None);
        // Either process cannot be read.
        assert_eq!(focus_in_window(true, None, Some(7), plain), None);
        assert_eq!(focus_in_window(true, None, None, plain), None);
        // The bound window is in front and owns the focus.
        assert_eq!(focus_in_window(true, Some(7), Some(7), plain), Some(false));
        assert_eq!(
            focus_in_window(true, Some(7), Some(7), || Some(true)),
            Some(true)
        );
    }
}
