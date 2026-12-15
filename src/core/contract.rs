use crate::{
    actions::contract::{ActionError, ActionExecutor},
    commands::contract::CommandResolver,
    safety::contract::{Impact, SafetyGate},
    uia::contract::{UiEvents, UiReader},
    verification::contract::{Verification, Verifier},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    Unmatched,
    Ambiguous,
    NeedsConfirmation(Impact),
    Blocked,
    ActionFailed(ActionError),
    Completed(Verification),
    /// The user stopped the command before this step ran.
    Stopped,
}

pub struct Engine<'a> {
    pub reader: &'a mut dyn UiReader,
    pub events: &'a mut dyn UiEvents,
    pub commands: &'a dyn CommandResolver,
    pub safety: &'a dyn SafetyGate,
    pub actions: &'a mut dyn ActionExecutor,
    pub verifier: &'a mut dyn Verifier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillStop {
    /// The step's anchor or parameter is missing, duplicated, or the tree is unreadable.
    Unresolved,
    PostconditionFailed,
    NeedsConfirmation(Impact),
    Blocked,
    ActionFailed(ActionError),
    Unverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillOutcome {
    Completed,
    Stopped { step: usize, reason: SkillStop },
}
