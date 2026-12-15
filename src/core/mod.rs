pub mod contract;

use crate::{
    actions::contract::Route,
    commands::{
        contract::{CommandResolver, Resolution},
        impact_for,
        speech::{SpeechResolver, clauses},
    },
    safety::contract::{Decision, Proposal},
    skills::contract::{ReplayResolution, Skill, SkillReplayer, SkillStep},
    verification::contract::Verification,
};
use contract::{Engine, SkillOutcome, SkillStop, StepOutcome};
use std::time::{Duration, Instant};

const POSTCONDITION_POLL: Duration = Duration::from_millis(50);

impl Engine<'_> {
    pub fn run_step(&mut self, command: &str, timeout: Duration) -> StepOutcome {
        self.resolve_and_dispatch(command, self.commands, timeout)
    }

    /// Execute the final transcript in order, resolving each clause from a fresh
    /// snapshot. Stop unless the current clause was allowed and verified.
    pub fn run_spoken_request(
        &mut self,
        transcript: &str,
        resolver: &SpeechResolver<'_>,
        timeout: Duration,
    ) -> Vec<StepOutcome> {
        let mut outcomes = Vec::new();
        for clause in clauses(transcript) {
            let outcome = self.resolve_and_dispatch(clause, resolver, timeout);
            outcomes.push(outcome);
            if outcome != StepOutcome::Completed(Verification::Verified) {
                break;
            }
        }
        outcomes
    }

    fn resolve_and_dispatch(
        &mut self,
        command: &str,
        resolver: &dyn CommandResolver,
        timeout: Duration,
    ) -> StepOutcome {
        let snapshot = self.reader.snapshot();
        let proposal = match resolver.resolve(command, &snapshot) {
            Resolution::Action(proposal) => proposal,
            Resolution::Unmatched => return StepOutcome::Unmatched,
            Resolution::Ambiguous => return StepOutcome::Ambiguous,
        };
        self.dispatch(proposal, timeout)
    }

    /// Replay a saved skill with no model: every action passes safety and must verify,
    /// and every postcondition must hold within `timeout`, or replay stops at that step.
    pub fn run_skill(
        &mut self,
        replayer: &dyn SkillReplayer,
        skill: &Skill,
        parameters: &[(&str, &str)],
        timeout: Duration,
    ) -> SkillOutcome {
        for (index, step) in skill.steps.iter().enumerate() {
            let stop = |reason| SkillOutcome::Stopped {
                step: index,
                reason,
            };
            let action = match self.resolve_skill_step(replayer, step, parameters, timeout) {
                ReplayResolution::Check(true) => continue,
                ReplayResolution::Check(false) => return stop(SkillStop::PostconditionFailed),
                ReplayResolution::Unresolved => return stop(SkillStop::Unresolved),
                ReplayResolution::Action(action) => action,
            };
            let anchor = match step {
                SkillStep::Act { anchor, .. } | SkillStep::SetFromParameter { anchor, .. } => {
                    anchor
                }
                SkillStep::CheckPresent(_) => return stop(SkillStop::Unresolved),
            };
            let impact = impact_for(&anchor.name, &action.operation);
            let reason = match self.dispatch(Proposal { action, impact }, timeout) {
                StepOutcome::Completed(Verification::Verified) => continue,
                StepOutcome::Completed(Verification::Unknown) => SkillStop::Unverified,
                StepOutcome::NeedsConfirmation(impact) => SkillStop::NeedsConfirmation(impact),
                StepOutcome::Blocked => SkillStop::Blocked,
                StepOutcome::ActionFailed(error) => SkillStop::ActionFailed(error),
                StepOutcome::Unmatched | StepOutcome::Ambiguous => SkillStop::Unresolved,
            };
            return stop(reason);
        }
        SkillOutcome::Completed
    }

    fn resolve_skill_step(
        &mut self,
        replayer: &dyn SkillReplayer,
        step: &SkillStep,
        parameters: &[(&str, &str)],
        timeout: Duration,
    ) -> ReplayResolution {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = self.reader.snapshot();
            let resolution = replayer.resolve_step(step, &snapshot, parameters);
            let now = Instant::now();
            if resolution != ReplayResolution::Check(false) || now >= deadline {
                return resolution;
            }
            std::thread::sleep(POSTCONDITION_POLL.min(deadline - now));
        }
    }

    fn dispatch(&mut self, proposal: Proposal, timeout: Duration) -> StepOutcome {
        match self.safety.assess(&proposal) {
            Decision::Allow => {}
            Decision::Confirm(impact) => return StepOutcome::NeedsConfirmation(impact),
            Decision::Block => return StepOutcome::Blocked,
        }

        self.events.discard_pending();
        let receipt = match self
            .actions
            .execute(&proposal.action, Route::BackgroundOnly)
        {
            Ok(receipt) => receipt,
            Err(error) => return StepOutcome::ActionFailed(error),
        };
        StepOutcome::Completed(self.verifier.verify(receipt, self.events, timeout))
    }
}
