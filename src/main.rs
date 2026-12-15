#![forbid(unsafe_code)]

use std::{env, time::Duration};
#[cfg(windows)]
use std::{error::Error, path::Path};
use zipline::{
    actions::FixtureExecutor,
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    safety::FixedPolicy,
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
};
#[cfg(windows)]
use zipline::{
    commands::contract::{CommandResolver, Resolution},
    voice::windows::listen_once,
};

fn main() {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        println!("Usage: zipline click save");
        #[cfg(windows)]
        println!("       zipline --voice <libvosk.dll> <model-directory>");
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
    #[cfg(windows)]
    let input = if args[0] == "--voice" {
        match voice_command(&args[1..], &snapshot) {
            Ok(Some(command)) => command,
            Ok(None) => return,
            Err(error) => {
                eprintln!("Voice input: {error}");
                std::process::exit(1);
            }
        }
    } else {
        args.join(" ")
    };
    #[cfg(not(windows))]
    let input = args.join(" ");

    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let mut engine = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    };
    match engine.run_step(&input, Duration::from_millis(200)) {
        StepOutcome::Completed(Verification::Verified) => {
            println!("Verified: invoked Save (simulated; no desktop changes).");
        }
        result => println!("Demo outcome: {result:?}"),
    }
}

#[cfg(windows)]
fn voice_command(args: &[String], snapshot: &Snapshot) -> Result<Option<String>, Box<dyn Error>> {
    let [dll, model] = args else {
        return Err("usage: zipline --voice <libvosk.dll> <model-directory>".into());
    };
    listen_once(Path::new(dll), Path::new(model), |partial| {
        if matches!(Grammar.resolve(partial, snapshot), Resolution::Action(_)) {
            eprintln!("Planning a possible command; awaiting final transcript.");
        }
    })
}
