use std::{process::Command, time::Duration};
use zipline::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::{
        FixtureGrammar,
        contract::{CommandResolver, Resolution},
    },
    core::contract::{Engine, StepOutcome},
    safety::{
        FixedPolicy,
        contract::{Impact, Proposal},
    },
    uia::{
        FixtureEventSink, FixtureUi,
        contract::{
            ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents,
        },
    },
    verification::{EventVerifier, contract::Verification},
};

const SAVE: ElementRef = ElementRef { snapshot: 1, id: 1 };
const SAVE_INVOKED: UiEvent = UiEvent {
    source: SAVE,
    kind: ChangeKind::Invoked,
};
const TIMEOUT: Duration = Duration::from_secs(1);

fn save_snapshot() -> Snapshot {
    Snapshot {
        version: SAVE.snapshot,
        quality: TreeQuality::Usable,
        elements: vec![Element {
            reference: SAVE,
            role: Role::Button,
            name: "Save".into(),
        }],
    }
}

fn save_action() -> Action {
    Action {
        target: SAVE,
        operation: Operation::Invoke,
    }
}

fn run(
    snapshot: Snapshot,
    events: &mut dyn UiEvents,
    command: &str,
    resolver: &dyn CommandResolver,
    executor: &mut dyn ActionExecutor,
) -> StepOutcome {
    Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events,
        commands: resolver,
        safety: &FixedPolicy,
        actions: executor,
        verifier: &mut EventVerifier,
    }
    .run_step(command, TIMEOUT)
}

struct NeverExecute;

impl ActionExecutor for NeverExecute {
    fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        panic!("the action must not be executed")
    }
}

struct EvidenceExecutor {
    sink: FixtureEventSink,
    emitted: Option<UiEvent>,
}

impl ActionExecutor for EvidenceExecutor {
    fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        if let Some(event) = self.emitted {
            self.sink.emit(event);
        }
        Ok(Receipt {
            expected: SAVE_INVOKED,
        })
    }
}

struct FixedProposal(Impact);

impl CommandResolver for FixedProposal {
    fn resolve(&self, _command: &str, _snapshot: &Snapshot) -> Resolution {
        Resolution::Action(Proposal {
            action: save_action(),
            impact: self.0,
        })
    }
}

#[test]
fn demo_verifies_the_fixture_end_to_end() {
    let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
        .args(["click", "save"])
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "Verified: invoked Save (simulated; no desktop changes).",
    );
}

#[test]
fn unrelated_event_does_not_verify_the_action() {
    let snapshot = save_snapshot();
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let unrelated = UiEvent {
        source: ElementRef {
            snapshot: 0,
            ..SAVE
        },
        kind: ChangeKind::Invoked,
    };
    let mut executor = EvidenceExecutor {
        sink: events.event_sink(),
        emitted: Some(unrelated),
    };

    assert_eq!(
        run(
            snapshot,
            &mut events,
            "click save",
            &FixtureGrammar,
            &mut executor
        ),
        StepOutcome::Completed(Verification::Unknown),
    );
}

#[test]
fn matching_evidence_queued_before_dispatch_does_not_verify_the_action() {
    let snapshot = save_snapshot();
    let mut events = FixtureUi::new(snapshot.clone(), [SAVE_INVOKED]);
    let mut executor = EvidenceExecutor {
        sink: events.event_sink(),
        emitted: None,
    };

    assert_eq!(
        run(
            snapshot,
            &mut events,
            "click save",
            &FixtureGrammar,
            &mut executor
        ),
        StepOutcome::Completed(Verification::Unknown),
    );
}

#[test]
fn stale_target_fails_before_verification() {
    let mut newer = save_snapshot();
    newer.version += 1;
    let mut events = FixtureUi::default();
    let mut executor = FixtureExecutor::new(newer, events.event_sink());

    assert_eq!(
        run(
            save_snapshot(),
            &mut events,
            "click save",
            &FixtureGrammar,
            &mut executor
        ),
        StepOutcome::ActionFailed(ActionError::StaleTarget),
    );
}

#[test]
fn no_match_or_multiple_matches_do_not_execute() {
    let mut snapshot = save_snapshot();
    let mut duplicate = snapshot.elements[0].clone();
    duplicate.reference.id += 1;
    snapshot.elements.push(duplicate);

    assert_eq!(
        run(
            snapshot.clone(),
            &mut FixtureUi::default(),
            "open calendar",
            &FixtureGrammar,
            &mut NeverExecute
        ),
        StepOutcome::Unmatched,
    );
    assert_eq!(
        run(
            snapshot,
            &mut FixtureUi::default(),
            "click save",
            &FixtureGrammar,
            &mut NeverExecute
        ),
        StepOutcome::Ambiguous,
    );
}

#[test]
fn confirmation_and_blocked_proposals_do_not_execute() {
    for impact in [
        Impact::Send,
        Impact::Delete,
        Impact::Pay,
        Impact::Permissions,
        Impact::Install,
        Impact::Unknown,
    ] {
        assert_eq!(
            run(
                save_snapshot(),
                &mut FixtureUi::default(),
                "",
                &FixedProposal(impact),
                &mut NeverExecute
            ),
            StepOutcome::NeedsConfirmation(impact),
        );
    }
    assert_eq!(
        run(
            save_snapshot(),
            &mut FixtureUi::default(),
            "",
            &FixedProposal(Impact::AdminOrUac),
            &mut NeverExecute
        ),
        StepOutcome::Blocked,
    );
}
