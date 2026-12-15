pub mod contract;

#[cfg(any(windows, test))]
mod layout;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::WindowsOverlay;

use contract::{Hint, Overlay};

pub struct NoOverlay;

impl Overlay for NoOverlay {
    fn show(&mut self, _hint: Hint<'_>) {}

    fn hide(&mut self) {}
}
