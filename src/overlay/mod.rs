pub mod contract;

use contract::{Hint, Overlay};

pub struct NoOverlay;

impl Overlay for NoOverlay {
    fn show(&mut self, _hint: Hint<'_>) {}

    fn hide(&mut self) {}
}
