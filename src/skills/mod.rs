pub mod contract;

use crate::uia::contract::Snapshot;
use contract::{
    RecordingUnavailable, ReplayResolution, Skill, SkillRecorder, SkillReplayer, SkillStep,
    SkillStore,
};
use std::collections::HashMap;

#[derive(Default)]
pub struct MemorySkills(HashMap<String, Skill>);

impl SkillStore for MemorySkills {
    fn save(&mut self, skill: Skill) {
        self.0.insert(skill.name.clone(), skill);
    }

    fn find(&self, name: &str) -> Option<&Skill> {
        self.0.get(name)
    }
}

pub struct NoRecorder;

impl SkillRecorder for NoRecorder {
    fn start(&mut self, _name: &str) -> Result<(), RecordingUnavailable> {
        Err(RecordingUnavailable)
    }

    fn capture(&mut self, _step: SkillStep) -> Result<(), RecordingUnavailable> {
        Err(RecordingUnavailable)
    }

    fn finish(&mut self) -> Result<Skill, RecordingUnavailable> {
        Err(RecordingUnavailable)
    }
}

pub struct NoReplay;

impl SkillReplayer for NoReplay {
    fn resolve_step(
        &self,
        _step: &SkillStep,
        _snapshot: &Snapshot,
        _parameters: &[(&str, &str)],
    ) -> ReplayResolution {
        ReplayResolution::Unresolved
    }
}
