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

/// Where an element is on screen, in physical virtual-desktop pixels. Right and bottom
/// are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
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

    /// Where an element of the latest snapshot is on screen right now. `None` when the
    /// reference is stale, or the element is gone, off screen or has no visible area.
    fn bounds(&mut self, _element: ElementRef) -> Option<Bounds> {
        None
    }

    /// The current value of an element of the latest snapshot, for a controls table.
    /// Empty for a password field, whose value is never read, and for a field that
    /// could not be confirmed not to be one. `None` when the reference is stale or the
    /// element has no value.
    fn value(&mut self, _element: ElementRef) -> Option<String> {
        None
    }

    /// True when an element of the latest snapshot is the file-name box of a standard
    /// Save As dialog.
    fn is_save_file_name(&mut self, _element: ElementRef) -> bool {
        false
    }

    /// What names this control and no other while it exists, such as UI Automation's
    /// runtime id, for an element of the latest snapshot. `None` when the reader has no
    /// such identity or cannot read it.
    fn identity(&mut self, _element: ElementRef) -> Option<Vec<i32>> {
        None
    }
}

pub trait UiEvents {
    /// Discard evidence already pending immediately before an action is dispatched.
    fn discard_pending(&mut self);

    /// Wait no longer than the remaining timeout. Return `None` when no event arrives.
    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent>;
}
