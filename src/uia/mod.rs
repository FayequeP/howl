pub mod contract;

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
    use super::shown_value;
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
}
