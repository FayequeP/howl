pub mod cli;
pub mod driver;
pub mod session;

use crate::{
    actions::contract::Route,
    brain::{ByokProvider, CredentialStore},
    migrate,
    ocr::contract::{OcrReader, Region},
    overlay::{NoOverlay, contract::Overlay},
    safety::AuditedPolicy,
    skills::FileSkills,
};
use cli::{CliConfig, RunMode, TargetSpec, help_text, parse_args};
use driver::connect_target;
use session::{AppSession, StdIo, UserIo, build_provider_brain};
use std::{path::Path, process::ExitCode};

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

    if let RunMode::ByokKey { provider, from_env } = &config.mode {
        return manage_byok_key(*provider, from_env.as_deref());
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
    if let RunMode::Voice { .. } = config.mode {
        eprintln!("Voice input: --voice requires Windows");
        return ExitCode::FAILURE;
    }

    let mut io = StdIo;
    run_with_config(config, &mut io)
}

fn manage_byok_key(provider: ByokProvider, from_env: Option<&str>) -> ExitCode {
    if !cfg!(windows) {
        eprintln!("BYOK key setup requires Windows Credential Manager.");
        return ExitCode::FAILURE;
    }
    let store = CredentialStore::default();
    let result = if let Some(variable) = from_env {
        let Ok(key) = std::env::var(variable) else {
            eprintln!("Could not read the BYOK key from the named environment variable.");
            return ExitCode::FAILURE;
        };
        store.set_api_key(provider, key.trim())
    } else {
        store.remove_api_key(provider)
    };
    match result {
        Ok(()) => {
            println!(
                "{} API key for {provider:?}.",
                if from_env.is_some() {
                    "Stored"
                } else {
                    "Removed"
                }
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Could not update the BYOK key: {error:?}");
            ExitCode::FAILURE
        }
    }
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

/// Renames the default task file and audit log Zipline's CLI kept in `dir` to the
/// current default names, unless the user chose other paths or the new file exists.
pub fn adopt_zipline_files(dir: &Path, config: &CliConfig) -> Vec<String> {
    let mut problems = Vec::new();
    for (legacy, current, default) in [
        (
            migrate::ZIPLINE_AUDIT_LOG,
            &config.audit_log,
            cli::DEFAULT_AUDIT_LOG,
        ),
        (
            migrate::ZIPLINE_SKILLS_FILE,
            &config.skills_file,
            cli::DEFAULT_SKILLS_FILE,
        ),
    ] {
        if current.as_path() == Path::new(default)
            && let Err(error) = migrate::move_file(&dir.join(legacy), &dir.join(default))
        {
            problems.push(format!("Could not rename {legacy} to {default}: {error}"));
        }
    }
    problems
}

fn run_with_config(config: CliConfig, io: &mut dyn UserIo) -> ExitCode {
    for problem in adopt_zipline_files(Path::new(""), &config) {
        io.eprintln(&problem);
    }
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
        RunMode::Voice { dll, model, file } => {
            let snapshot = driver.snapshot();
            match listen_for_voice(dll, model, file.as_deref(), &snapshot, io) {
                Ok(Some(transcript)) => Some(transcript),
                Ok(None) => {
                    if file.is_some() {
                        io.println("No speech recognized; no command ran.");
                    }
                    return ExitCode::SUCCESS;
                }
                Err(error) => {
                    io.eprintln(&format!("Voice input: {error}"));
                    io.eprintln(
                        "Check your offline voice setup or try a recording with --voice-file.",
                    );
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
        RunMode::Voice { .. } => {
            if let Some(transcript) = transcript {
                session.run_spoken_request(&transcript, io)
            } else {
                ExitCode::SUCCESS
            }
        }
        RunMode::Help | RunMode::Ocr { .. } | RunMode::ByokKey { .. } => ExitCode::SUCCESS,
    }
}

#[cfg(windows)]
fn listen_for_voice(
    dll: &std::path::Path,
    model: &std::path::Path,
    file: Option<&std::path::Path>,
    snapshot: &crate::uia::contract::Snapshot,
    io: &mut dyn UserIo,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    use crate::commands::{
        contract::{CommandResolver, Resolution},
        speech::{SpeechResolver, is_dictation, next_clause},
        vocabulary,
    };
    use crate::voice::{
        PhraseBiased,
        windows::{Vosk, listen_once, transcribe_file},
    };
    let resolver = SpeechResolver::default();
    let on_partial = |partial: &str| {
        let (clause, _) = next_clause(partial, snapshot);
        if matches!(resolver.resolve(clause, snapshot), Resolution::Action(_)) {
            io.eprintln("Planning a possible command; awaiting final transcript.");
        }
    };
    let load = || {
        let open = Vosk::load(dll, model)?;
        let mut phrases = vocabulary(snapshot);
        phrases.extend(["run", "skill", "with", "as"].map(str::to_owned));
        Ok(PhraseBiased::new(
            open.with_phrases(&phrases)?,
            open,
            |text| is_dictation(text) || session::spoken_skill_request(text).is_some(),
        ))
    };
    let heard = match file {
        Some(path) => transcribe_file(path, load),
        None => listen_once(load, on_partial),
    }?;
    match &heard {
        Some(command) => io.eprintln(&format!("Heard: “{command}”")),
        None => io.eprintln("Heard nothing; no command ran."),
    }
    Ok(heard)
}

#[cfg(not(windows))]
fn listen_for_voice(
    _dll: &std::path::Path,
    _model: &std::path::Path,
    _file: Option<&std::path::Path>,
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
