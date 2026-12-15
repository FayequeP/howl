#![forbid(unsafe_code)]

use std::{env, process::ExitCode, time::Duration};
use zipline::{
    actions::FixtureExecutor,
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    safety::AuditedPolicy,
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
};

fn main() -> ExitCode {
    let input = env::args().skip(1).collect::<Vec<_>>().join(" ");
    if input.is_empty() {
        println!("Usage: zipline click save");
        return ExitCode::SUCCESS;
    }

    let safety = match AuditedPolicy::open("zipline-audit.log") {
        Ok(safety) => safety,
        Err(error) => {
            eprintln!("Demo blocked: could not open zipline-audit.log: {error}");
            return ExitCode::FAILURE;
        }
    };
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
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let mut engine = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &safety,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    };
    match engine.run_step(&input, Duration::from_millis(200)) {
        StepOutcome::Completed(Verification::Verified) => {
            println!("Verified: invoked Save (simulated; no desktop changes).");
        }
        result => println!("Demo outcome: {result:?}"),
    }
    ExitCode::SUCCESS
}
