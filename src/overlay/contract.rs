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

pub trait Overlay {
    fn show(&mut self, hint: Hint<'_>);
    fn hide(&mut self);
}
