use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementRef {
    /// The snapshot generation that issued the reference.
    pub snapshot: u64,
    pub id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Button,
    Edit,
    Checkbox,
    Document,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeQuality {
    Usable,
    Partial,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub reference: ElementRef,
    pub role: Role,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub version: u64,
    pub quality: TreeQuality,
    pub elements: Vec<Element>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Invoked,
    ValueChanged,
    StateChanged,
    SelectionChanged,
    Scrolled,
    StructureChanged,
    FocusChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiEvent {
    pub source: ElementRef,
    pub kind: ChangeKind,
}

pub trait UiReader {
    fn snapshot(&mut self) -> Snapshot;
}

pub trait UiEvents {
    /// Discard evidence already pending immediately before an action is dispatched.
    fn discard_pending(&mut self);

    /// Wait no longer than the remaining timeout. Return `None` when no event arrives.
    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent>;
}
