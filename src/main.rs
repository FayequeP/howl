#![forbid(unsafe_code)]

use std::{env, time::Duration};
use zipline::{
    actions::FixtureExecutor,
    commands::FixtureGrammar,
    core::contract::{Engine, StepOutcome},
    safety::FixedPolicy,
    uia::{
        FixtureUi,
        contract::{ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent},
    },
    verification::{EventVerifier, contract::Verification},
};

fn main() {
    let input = env::args().skip(1).collect::<Vec<_>>().join(" ");
    if input.is_empty() {
        println!("Usage: zipline click save");
        return;
    }

    let target = ElementRef { snapshot: 1, id: 1 };
    let snapshot = Snapshot {
        version: target.snapshot,
        quality: TreeQuality::Usable,
        elements: vec![Element {
            reference: target,
            role: Role::Button,
            name: "Save".into(),
        }],
    };
    let mut engine = Engine {
        reader: &mut FixtureUi::new(snapshot.clone(), []),
        events: &mut FixtureUi::new(
            snapshot.clone(),
            [UiEvent {
                source: target,
                kind: ChangeKind::Invoked,
            }],
        ),
        commands: &FixtureGrammar,
        safety: &FixedPolicy,
        actions: &mut FixtureExecutor(snapshot),
        verifier: &mut EventVerifier,
    };
    match engine.run_step(&input, Duration::from_millis(200)) {
        StepOutcome::Completed(Verification::Verified) => {
            println!("Verified: invoked Save (simulated; no desktop changes).");
        }
        result => println!("Demo outcome: {result:?}"),
    }
}
