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
    commands::contract::{CommandResolver, Resolution},
    voice::windows::{Vosk, Zipformer, listen_once},
};

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() {
        println!("Usage: zipline click save");
        #[cfg(windows)]
        {
            println!("       zipline --voice <libvosk.dll> <model-directory>");
            println!("       zipline --voice-sherpa <sherpa-onnx-c-api.dll> <model-directory>");
        }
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
    let input = if matches!(args[0].as_str(), "--voice" | "--voice-sherpa") {
        match voice_command(&args, &snapshot) {
            Ok(Some(command)) => command,
            Ok(None) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Voice input: {error}");
                eprintln!("Use the typed command bar or run `zipline click save` without voice.");
                return ExitCode::FAILURE;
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

#[cfg(windows)]
fn voice_command(args: &[String], snapshot: &Snapshot) -> Result<Option<String>, Box<dyn Error>> {
    let [mode, dll, model] = args else {
        return Err("expected a runtime DLL and a model directory (see `zipline` usage)".into());
    };
    let (dll, model) = (Path::new(dll), Path::new(model));
    let on_partial = |partial: &str| {
        if matches!(Grammar.resolve(partial, snapshot), Resolution::Action(_)) {
            eprintln!("Planning a possible command; awaiting final transcript.");
        }
    };
    if mode == "--voice-sherpa" {
        listen_once(|| Zipformer::load(dll, model), on_partial)
    } else {
        listen_once(|| Vosk::load(dll, model), on_partial)
    }
}
