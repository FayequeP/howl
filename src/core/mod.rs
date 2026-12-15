pub mod contract;

use crate::{
    actions::contract::{Action, ActionError, Receipt, Route},
    commands::speech::{SpeechResolver, next_clause},
    safety::{
        assess_resolved_target,
        contract::{Decision, Impact, Proposal},
    },
    skills::contract::{ReplayResolution, Skill, SkillReplayer, SkillStep},
    uia::contract::{Bounds, ElementRef, Snapshot, UiEvent, UiEvents, UiReader},
    verification::contract::Verification,
};
use contract::{
    Engine, InstructionLoop, NoOperator, Planned, Report, Resolved, Scope, Settings, SkillOutcome,
    SkillStop, SplitScope, Stage, Step, StepOutcome,
};
use std::time::{Duration, Instant};

const POSTCONDITION_POLL: Duration = Duration::from_millis(50);

impl Engine<'_> {
    pub fn run_step(&mut self, command: &str, timeout: Duration) -> StepOutcome {
        let snapshot = self.reader.snapshot();
        let commands = self.commands;
        self.run_on(snapshot, Step::command(command, commands), timeout)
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
        let mut remaining = transcript.trim();
        while !remaining.is_empty() {
            let snapshot = self.reader.snapshot();
            let (clause, tail) = next_clause(remaining, &snapshot);
            let outcome = self.run_on(snapshot, Step::command(clause, resolver), timeout);
            outcomes.push(outcome);
            if outcome != StepOutcome::Completed(Verification::Verified) {
                break;
            }
            remaining = tail;
        }
        outcomes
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
            let (snapshot, resolution) =
                self.resolve_skill_step(replayer, step, parameters, timeout);
            let action = match resolution {
                ReplayResolution::Check(true) => continue,
                ReplayResolution::Check(false) => return stop(SkillStop::PostconditionFailed),
                ReplayResolution::Unresolved => return stop(SkillStop::Unresolved),
                ReplayResolution::Action(_) if matches!(step, SkillStep::CheckPresent(_)) => {
                    return stop(SkillStop::Unresolved);
                }
                ReplayResolution::Action(action) => action,
            };
            let proposal = Proposal {
                action,
                impact: Impact::Routine,
            };
            let step = Step::new(move |_: &Snapshot| Resolved::Proposal(proposal.clone()));
            let reason = match self.run_on(snapshot, step, timeout) {
                StepOutcome::Completed(Verification::Verified) => continue,
                StepOutcome::Completed(Verification::Unknown) => SkillStop::Unverified,
                StepOutcome::NeedsConfirmation(impact) => SkillStop::NeedsConfirmation(impact),
                // The engine outlines nothing, so `Stopped` cannot come back from it.
                StepOutcome::Blocked | StepOutcome::Stopped => SkillStop::Blocked,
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
    ) -> (Snapshot, ReplayResolution) {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = self.reader.snapshot();
            let resolution = replayer.resolve_step(step, &snapshot, parameters);
            let now = Instant::now();
            if resolution != ReplayResolution::Check(false) || now >= deadline {
                return (snapshot, resolution);
            }
            std::thread::sleep(POSTCONDITION_POLL.min(deadline - now));
        }
    }

    /// Run one step through the shared instruction loop. The engine asks nobody, so a
    /// sensitive action stops with `NeedsConfirmation`.
    fn run_on(&mut self, snapshot: Snapshot, step: Step<'_>, timeout: Duration) -> StepOutcome {
        let mut scope = SplitScope {
            reader: &mut *self.reader,
            events: &mut *self.events,
            actions: &mut *self.actions,
        };
        InstructionLoop {
            scope: &mut scope,
            safety: self.safety,
            verifier: &mut *self.verifier,
            operator: &mut NoOperator,
            settings: Settings {
                route: Route::BackgroundOnly,
                confirm_live: true,
                timeout,
            },
        }
        .run_on(snapshot, step)
        .outcome
    }
}

impl InstructionLoop<'_> {
    /// Run one step against a fresh snapshot of the scope. This is the one entry point
    /// the tray, the CLI, the engine, the planner and replay share.
    pub fn run(&mut self, step: Step<'_>) -> Report {
        let snapshot = self.scope.snapshot();
        self.run_on(snapshot, step)
    }

    /// Run one step against `snapshot`, which must come from this scope.
    pub fn run_on(&mut self, snapshot: Snapshot, mut step: Step<'_>) -> Report {
        let mut report = Report {
            outcome: StepOutcome::Unmatched,
            before: snapshot,
            target: None,
            operation: None,
            impact: None,
            bounds: None,
            approved: false,
            suggested: false,
            dialog: None,
        };
        let (proposal, suggested) = match step.resolve(&report.before) {
            Resolved::Proposal(proposal) => (proposal, false),
            Resolved::Suggested(action) => (
                Proposal {
                    action,
                    impact: Impact::Routine,
                },
                true,
            ),
            Resolved::Ambiguous => {
                report.outcome = StepOutcome::Ambiguous;
                return report;
            }
            Resolved::Unmatched => return report,
        };
        self.operator.stage(Stage::Resolved);
        report.suggested = suggested;
        report.operation = Some(proposal.action.operation.clone());
        let require_confirmation =
            suggested || (self.settings.confirm_live && !self.scope.is_simulated());
        let (proposal, element) =
            match assess_resolved_target(&report.before, proposal, require_confirmation) {
                Ok((proposal, element)) => (proposal, element.clone()),
                Err(error) => {
                    report.outcome = StepOutcome::ActionFailed(error);
                    return report;
                }
            };
        let target = proposal.action.target;
        report.target = Some(element.clone());
        report.impact = Some(proposal.impact);

        let decision = self.safety.assess(&proposal);
        self.operator.stage(Stage::Checked(decision));
        match decision {
            Decision::Allow => {}
            Decision::Block => {
                report.bounds = self.scope.bounds(target);
                report.outcome = StepOutcome::Blocked;
                return report;
            }
            Decision::Confirm(impact) => {
                let bounds = self.scope.bounds(target);
                let planned = Planned {
                    impact,
                    ..planned(&element, &proposal, bounds, false)
                };
                if !self.operator.confirm(&planned) {
                    report.bounds = bounds;
                    report.outcome = StepOutcome::NeedsConfirmation(impact);
                    return report;
                }
                report.approved = true;
            }
        }

        let bounds = self.scope.bounds(target);
        if !self
            .operator
            .about_to_act(&planned(&element, &proposal, bounds, report.approved))
        {
            report.bounds = bounds;
            report.outcome = StepOutcome::Stopped;
            return report;
        }
        self.operator.stage(Stage::Outlined);

        self.scope.before_action(&proposal.action, &element);
        self.scope.discard_pending();
        let mut verification = match self.scope.execute(&proposal.action, self.settings.route) {
            Ok(receipt) => {
                self.operator.stage(Stage::Acted);
                let verification =
                    self.verifier
                        .verify(receipt, &mut *self.scope, self.settings.timeout);
                if verification == Verification::Unknown && self.scope.effect_seen() {
                    Verification::Verified
                } else {
                    verification
                }
            }
            Err(error) => {
                report.bounds = self.scope.bounds(target);
                // A click whose handler opens a modal dialog can time out in the
                // executor although it landed: the dialog it opened is the evidence.
                let Some(title) = self.scope.follow_dialog() else {
                    report.outcome = StepOutcome::ActionFailed(error);
                    return report;
                };
                self.operator.stage(Stage::Acted);
                self.operator.stage(Stage::DialogFollowed);
                report.dialog = Some(title);
                self.operator.stage(Stage::Verified(Verification::Verified));
                report.outcome = StepOutcome::Completed(Verification::Verified);
                return report;
            }
        };
        report.bounds = self.scope.bounds(target);
        if let Some(title) = self.scope.follow_dialog() {
            self.operator.stage(Stage::DialogFollowed);
            report.dialog = Some(title);
            verification = Verification::Verified;
        }
        self.operator.stage(Stage::Verified(verification));
        report.outcome = StepOutcome::Completed(verification);
        report
    }
}

fn planned<'a>(
    target: &'a crate::uia::contract::Element,
    proposal: &'a Proposal,
    bounds: Option<Bounds>,
    approved: bool,
) -> Planned<'a> {
    Planned {
        target,
        operation: &proposal.action.operation,
        impact: proposal.impact,
        bounds,
        approved,
    }
}

impl UiReader for SplitScope<'_> {
    fn snapshot(&mut self) -> Snapshot {
        self.reader.snapshot()
    }

    fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
        self.reader.bounds(element)
    }
}

impl UiEvents for SplitScope<'_> {
    fn discard_pending(&mut self) {
        self.events.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.events.next_event(timeout)
    }
}

impl Scope for SplitScope<'_> {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.actions.execute(action, route)
    }

    fn is_simulated(&self) -> bool {
        self.actions.is_simulated()
    }
}
