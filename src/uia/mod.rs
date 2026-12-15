pub mod contract;

use contract::{Snapshot, TreeQuality, UiEvent, UiEvents, UiReader};
use std::{collections::VecDeque, time::Duration};

pub struct FixtureUi {
    snapshot: Snapshot,
    events: VecDeque<UiEvent>,
}

impl FixtureUi {
    pub fn new(snapshot: Snapshot, events: impl IntoIterator<Item = UiEvent>) -> Self {
        Self {
            snapshot,
            events: events.into_iter().collect(),
        }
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
    fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
        self.events.pop_front()
    }
}
