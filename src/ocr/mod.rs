pub mod contract;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::{WindowsOcr, read_gray};

use contract::{OcrReader, OcrUnavailable, Region, TextLine};

pub struct NoOcr;

impl OcrReader for NoOcr {
    fn read_region(&mut self, _changed: Region) -> Result<Vec<TextLine>, OcrUnavailable> {
        Err(OcrUnavailable)
    }
}
