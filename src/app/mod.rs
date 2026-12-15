pub mod cli;
pub mod driver;
pub mod session;

use crate::{
    actions::contract::Route,
    brain::CredentialStore,
    ocr::contract::{OcrReader, Region},
    overlay::{NoOverlay, contract::Overlay},
    safety::AuditedPolicy,
    skills::FileSkills,
};
use cli::{CliConfig, RunMode, TargetSpec, help_text, parse_args};
use driver::connect_target;
use session::{AppSession, StdIo, UserIo, build_provider_brain};
use std::process::ExitCode;

pub fn run_cli<I, S>(args: I) -> ExitCode
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let config = match parse_args(args) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("Error: {error}");
            return ExitCode::FAILURE;
        }
    };

    if matches!(config.mode, RunMode::Help) {
        println!("{}", help_text());
        return ExitCode::SUCCESS;
    }

    if let RunMode::Ocr {
        x,
        y,
        width,
        height,
    } = config.mode
    {
        return run_ocr_cli(Region {
            x,
            y,
            width,
            height,
        });
    }

    #[cfg(not(windows))]
    if matches!(config.mode, RunMode::Voice { .. }) {
        eprintln!("Voice input: --voice requires Windows");
        return ExitCode::FAILURE;
    }

    let interactive = matches!(config.mode, RunMode::Interactive);
    let mut io = StdIo::new(interactive);
    run_with_config(config, &mut io)
}

fn run_ocr_cli(region: Region) -> ExitCode {
    let mut ocr = default_ocr();
    match ocr.read_region(region) {
        Ok(lines) => {
            if lines.is_empty() {
                println!("OCR: no text recognized.");
            } else {
                for line in lines {
                    println!(
                        "OCR [{},{},{}x{}]: {}",
                        line.region.x,
                        line.region.y,
                        line.region.width,
                        line.region.height,
                        line.text
                    );
                }
            }
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!(
                "OCR unavailable: requires an interactive Windows desktop with an installed OCR language."
            );
            ExitCode::FAILURE
        }
    }
}

fn run_with_config(config: CliConfig, io: &mut dyn UserIo) -> ExitCode {
    let safety = match AuditedPolicy::open(&config.audit_log) {
        Ok(safety) => Box::new(safety),
        Err(error) => {
            let prefix = if !config.explicit_target && matches!(config.target, TargetSpec::Fixture)
            {
                "Demo blocked"
            } else {
                "Safety blocked"
            };
            io.eprintln(&format!(
                "{prefix}: could not open {}: {error}",
                config.audit_log.display()
            ));
            return ExitCode::FAILURE;
        }
    };

    let skills = match FileSkills::open(&config.skills_file) {
        Ok(skills) => skills,
        Err(error) => {
            io.eprintln(&format!(
                "Could not open skills file {}: {error}",
                config.skills_file.display()
            ));
            return ExitCode::FAILURE;
        }
    };

    let credentials = CredentialStore::default();
    let brain = match build_provider_brain(&config, credentials.clone(), io) {
        Ok(brain) => brain,
        Err(error) => {
            io.eprintln(&error);
            return ExitCode::FAILURE;
        }
    };

    let mut driver = match connect_target(&config.target) {
        Ok(driver) => driver,
        Err(error) => {
            io.eprintln(&format!("Target error: {error}"));
            return ExitCode::FAILURE;
        }
    };

    let overlay = default_overlay(config.overlay);
    let ocr = default_ocr();
    let route = if config.allow_foreground {
        Route::ForegroundAllowed
    } else {
        Route::BackgroundOnly
    };

    let transcript = match &config.mode {
        RunMode::Voice { dll, model } => {
            let snapshot = driver.snapshot();
            match listen_for_voice(dll, model, &snapshot, io) {
                Ok(Some(transcript)) => Some(transcript),
                Ok(None) => return ExitCode::SUCCESS,
                Err(error) => {
                    io.eprintln(&format!("Voice input: {error}"));
                    return ExitCode::FAILURE;
                }
            }
        }
        _ => None,
    };

    let mut session = AppSession::new(
        driver,
        safety,
        overlay,
        ocr,
        brain,
        credentials,
        skills,
        route,
        config.timeout,
    );

    match config.mode {
        RunMode::Interactive => session.run_repl(io),
        RunMode::Command(command) => session.run_one_shot(&command, io),
        RunMode::Voice { .. } => {
            if let Some(transcript) = transcript {
                session.run_spoken_request(&transcript, io)
            } else {
                ExitCode::SUCCESS
            }
        }
        RunMode::Help | RunMode::Ocr { .. } => ExitCode::SUCCESS,
    }
}

#[cfg(windows)]
fn listen_for_voice(
    dll: &std::path::Path,
    model: &std::path::Path,
    snapshot: &crate::uia::contract::Snapshot,
    io: &mut dyn UserIo,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    use crate::commands::{
        contract::{CommandResolver, Resolution},
        speech::{SpeechResolver, clauses},
    };
    let resolver = SpeechResolver::default();
    crate::voice::windows::listen_once(dll, model, |partial| {
        if clauses(partial).next().is_some_and(|clause| {
            matches!(resolver.resolve(clause, snapshot), Resolution::Action(_))
        }) {
            io.eprintln("Planning a possible command; awaiting final transcript.");
        }
    })
}

#[cfg(not(windows))]
fn listen_for_voice(
    _dll: &std::path::Path,
    _model: &std::path::Path,
    _snapshot: &crate::uia::contract::Snapshot,
    _io: &mut dyn UserIo,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    Err("--voice requires Windows".into())
}

fn default_overlay(enabled: bool) -> Box<dyn Overlay> {
    if !enabled {
        return Box::new(NoOverlay);
    }
    #[cfg(windows)]
    {
        match crate::overlay::WindowsOverlay::new() {
            Ok(overlay) => Box::new(overlay),
            Err(_) => Box::new(NoOverlay),
        }
    }
    #[cfg(not(windows))]
    {
        Box::new(NoOverlay)
    }
}

fn default_ocr() -> Box<dyn OcrReader> {
    #[cfg(windows)]
    {
        Box::new(crate::ocr::WindowsOcr)
    }
    #[cfg(not(windows))]
    {
        Box::new(crate::ocr::NoOcr)
    }
}
