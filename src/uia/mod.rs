pub mod contract;

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) mod native;
#[cfg(windows)]
pub use native::{NativeUi, NativeUiEvents};

use contract::{Snapshot, TreeQuality, UiEvent, UiEvents, UiReader};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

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
}

impl UiEvents for FixtureUi {
    fn discard_pending(&mut self) {
        self.events.0.borrow_mut().clear();
    }

    fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
        self.events.0.borrow_mut().pop_front()
    }
}
