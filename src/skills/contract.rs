use crate::{
    actions::contract::{Action, Operation},
    uia::contract::{Role, Snapshot},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub role: Role,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillStep {
    Act {
        anchor: Anchor,
        operation: Operation,
    },
    SetFromParameter {
        anchor: Anchor,
        parameter: String,
    },
    AppendFromParameter {
        anchor: Anchor,
        parameter: String,
        spoken: bool,
    },
    CheckPresent(Anchor),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub steps: Vec<SkillStep>,
}

pub trait SkillStore {
    fn save(&mut self, skill: Skill);
    fn find(&self, name: &str) -> Option<&Skill>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordingUnavailable;

pub trait SkillRecorder {
    fn start(&mut self, name: &str) -> Result<(), RecordingUnavailable>;
    fn capture(&mut self, step: SkillStep) -> Result<(), RecordingUnavailable>;
    fn finish(&mut self) -> Result<Skill, RecordingUnavailable>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayResolution {
    Action(Action),
    Check(bool),
    Unresolved,
}

pub trait SkillReplayer {
    /// Resolve against the current snapshot. The core applies safety and executes any action.
    fn resolve_step(
        &self,
        step: &SkillStep,
        snapshot: &Snapshot,
        parameters: &[(&str, &str)],
    ) -> ReplayResolution;
}
