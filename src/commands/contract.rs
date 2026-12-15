use crate::{safety::contract::Proposal, uia::contract::Snapshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Action(Proposal),
    Unmatched,
    Ambiguous,
}

pub trait CommandResolver {
    fn resolve(&self, command: &str, snapshot: &Snapshot) -> Resolution;
}
