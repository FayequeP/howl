#![forbid(unsafe_code)]

use std::{env, process::ExitCode, time::Duration};
#[cfg(windows)]
use std::{error::Error, path::Path};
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
#[cfg(windows)]
use zipline::{
    commands::{
        contract::{CommandResolver, Resolution},
        speech::{SpeechResolver, clauses},
    },
    voice::windows::listen_once,
};

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        println!("Usage: zipline click save");
        #[cfg(windows)]
        println!("       zipline --voice <libvosk.dll> <model-directory>");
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
    #[cfg(windows)]
    let transcript = if args[0] == "--voice" {
        match voice_command(&args[1..], &snapshot) {
            Ok(Some(command)) => Some(command),
            Ok(None) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Voice input: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        None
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
    let timeout = Duration::from_millis(200);
    #[cfg(windows)]
    if let Some(transcript) = transcript {
        for outcome in engine.run_spoken_request(&transcript, &SpeechResolver::default(), timeout) {
            report(outcome);
        }
        return ExitCode::SUCCESS;
    }
    report(engine.run_step(&args.join(" "), timeout));
    ExitCode::SUCCESS
}

fn report(outcome: StepOutcome) {
    match outcome {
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
        if clauses(partial).next().is_some_and(|clause| {
            matches!(
                SpeechResolver::default().resolve(clause, snapshot),
                Resolution::Action(_)
            )
        }) {
            eprintln!("Planning a possible command; awaiting final transcript.");
        }
    })
}
