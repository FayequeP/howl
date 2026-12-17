#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod annotation;
#[cfg(any(windows, test))]
mod companion;
pub mod contract;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod label;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod layout;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod paint;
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
