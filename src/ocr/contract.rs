#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextLine {
    pub region: Region,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OcrUnavailable;

pub trait OcrReader {
    fn read_region(&mut self, changed: Region) -> Result<Vec<TextLine>, OcrUnavailable>;
}
