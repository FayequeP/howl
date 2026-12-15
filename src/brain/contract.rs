use crate::{actions::contract::Action, uia::contract::Element};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrainMode {
    Disabled,
    LocalCpu,
    RemoteOptIn,
}

pub struct DecisionContext<'a> {
    pub command: &'a str,
    /// Untrusted accessibility data; callers must minimize and redact remote inputs.
    pub changed_elements: &'a [Element],
}

pub trait Brain {
    fn mode(&self) -> BrainMode;
    fn suggest(&mut self, context: DecisionContext<'_>) -> Option<Action>;
}
