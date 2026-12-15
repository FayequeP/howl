#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintKind {
    Progress,
    ConfirmationRequired,
    Result,
}

pub struct Hint<'a> {
    pub kind: HintKind,
    pub text: &'a str,
}

/// Target bounds in physical virtual-desktop pixels. Right and bottom are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub trait Overlay {
    fn show(&mut self, hint: Hint<'_>);

    fn show_target(&mut self, hint: Hint<'_>, _target: TargetRect) {
        self.show(hint);
    }

    fn hide(&mut self);
}
