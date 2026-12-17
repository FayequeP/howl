use crate::actions::contract::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Impact {
    Routine,
    Send,
    Delete,
    Pay,
    Permissions,
    Install,
    /// Moves something somewhere else, such as a file dragged into another folder.
    Move,
    Unknown,
    AdminOrUac,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub action: Action,
    /// Assigned by trusted application logic, never by on-screen text or a model.
    pub impact: Impact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Confirm(Impact),
    Block,
}

pub trait SafetyGate {
    fn assess(&self, proposal: &Proposal) -> Decision;
}
