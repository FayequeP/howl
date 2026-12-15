use super::{
    cli::{CliConfig, TargetSpec, parse_brain_spec, parse_byok_provider},
    driver::{DriverEvents, UiDriver, connect_target},
};
use crate::{
    actions::contract::{Action, ActionError, Operation, Route},
    brain::{
        CredentialStore, ProviderBrain, ProviderConfig,
        contract::{Brain, BrainMode, DecisionContext},
    },
    commands::{
        Grammar,
        contract::{CommandResolver, Resolution},
        normalize_name,
        speech::{SpeechResolver, next_clause},
    },
    core::contract::{SkillOutcome, SkillStop},
    ocr::contract::{OcrReader, Region},
    overlay::contract::{Hint, HintKind, Overlay},
    safety::{
        assess_resolved_target,
        contract::{Decision, Impact, Proposal, SafetyGate},
    },
    skills::{
        AnchorReplayer, FileSkills, MemoryRecorder, capture_verified,
        contract::{ReplayResolution, SkillRecorder, SkillReplayer, SkillStep, SkillStore},
    },
    uia::contract::{Element, Role, Snapshot, TreeQuality},
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, IsTerminal, Write},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

const POSTCONDITION_POLL: Duration = Duration::from_millis(50);
const INSPECT_LIMIT: usize = 60;

const REMOTE_PRIVACY_WARNING: &str = "Privacy warning: remote providers receive redacted commands and accessible element names, and BYOK providers may bill your account.";

pub trait UserIo {
    fn confirm(&mut self, prompt: &str) -> io::Result<bool>;
    fn println(&mut self, line: &str);
    fn eprintln(&mut self, line: &str);
}

pub struct StdIo;

impl UserIo for StdIo {
    fn confirm(&mut self, prompt: &str) -> io::Result<bool> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Ok(false);
        }
        let mut stdout = io::stdout();
        write!(stdout, "{prompt} [y/N]: ")?;
        stdout.flush()?;
        let mut answer = String::new();
        let read = io::stdin().lock().read_line(&mut answer)?;
        if read == 0 {
            return Ok(false);
        }
        let answer = answer.trim().to_ascii_lowercase();
        Ok(matches!(answer.as_str(), "y" | "yes"))
    }

    fn println(&mut self, line: &str) {
        println!("{line}");
    }

    fn eprintln(&mut self, line: &str) {
        eprintln!("{line}");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepReport {
    Unmatched {
        tree_quality: TreeQuality,
    },
    Ambiguous,
    NeedsConfirmation(Impact),
    Blocked,
    ActionFailed(ActionError),
    Completed {
        verification: Verification,
        target_name: String,
        operation: Operation,
        simulated: bool,
        recorded: bool,
        used_brain: bool,
    },
}

pub struct AppSession {
    driver: Box<dyn UiDriver>,
    safety: Box<dyn SafetyGate>,
    overlay: Box<dyn Overlay>,
    ocr: Box<dyn OcrReader>,
    brain: Box<dyn Brain>,
    credentials: CredentialStore,
    skills: FileSkills,
    recorder: MemoryRecorder,
    record_params: Vec<(String, String)>,
    route: Route,
    timeout: Duration,
}

impl AppSession {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        driver: Box<dyn UiDriver>,
        safety: Box<dyn SafetyGate>,
        overlay: Box<dyn Overlay>,
        ocr: Box<dyn OcrReader>,
        brain: Box<dyn Brain>,
        credentials: CredentialStore,
        skills: FileSkills,
        route: Route,
        timeout: Duration,
    ) -> Self {
        Self {
            driver,
            safety,
            overlay,
            ocr,
            brain,
            credentials,
            skills,
            recorder: MemoryRecorder::default(),
            record_params: Vec::new(),
            route,
            timeout,
        }
    }

    pub fn driver_label(&self) -> &str {
        self.driver.label()
    }

    pub fn brain_mode(&self) -> BrainMode {
        self.brain.mode()
    }

    pub fn set_brain(&mut self, brain: Box<dyn Brain>) {
        self.brain = brain;
    }

    pub fn set_driver(&mut self, driver: Box<dyn UiDriver>) {
        self.driver = driver;
    }

    pub fn run_command(&mut self, command: &str, io: &mut dyn UserIo) -> StepReport {
        let before = self.driver.snapshot();
        self.run_with_resolver(command, &Grammar, &before, io)
    }

    fn run_with_resolver(
        &mut self,
        command: &str,
        resolver: &dyn CommandResolver,
        before: &Snapshot,
        io: &mut dyn UserIo,
    ) -> StepReport {
        let (action, used_brain) = match resolver.resolve(command, before) {
            Resolution::Action(proposal) => (proposal.action, false),
            Resolution::Ambiguous => {
                self.show_hint(HintKind::Result, "Ambiguous target; be more specific.");
                return StepReport::Ambiguous;
            }
            Resolution::Unmatched => match self.suggest_with_brain(command, before) {
                Some(action) => (action, true),
                None => {
                    self.show_hint(HintKind::Result, "No matching control found.");
                    return StepReport::Unmatched {
                        tree_quality: before.quality,
                    };
                }
            },
        };

        self.execute_action(action, before, used_brain, io)
    }

    pub fn run_skill(
        &mut self,
        name: &str,
        parameters: &[(&str, &str)],
        io: &mut dyn UserIo,
    ) -> Result<SkillOutcome, String> {
        let skill = self
            .skills
            .find(name)
            .cloned()
            .ok_or_else(|| format!("skill '{name}' not found"))?;
        for (index, step) in skill.steps.iter().enumerate() {
            if let SkillStep::SetFromParameter { parameter, .. }
            | SkillStep::AppendFromParameter { parameter, .. } = step
            {
                let mut values = parameters
                    .iter()
                    .filter(|(key, _)| key == parameter)
                    .map(|(_, value)| *value);
                let valid =
                    matches!(values.next(), Some(first) if values.all(|other| other == first));
                if !valid {
                    self.show_hint(
                        HintKind::Result,
                        &format!("Skill stopped: missing parameter '{parameter}'."),
                    );
                    return Ok(SkillOutcome::Stopped {
                        step: index,
                        reason: SkillStop::Unresolved,
                    });
                }
            }
        }
        let replayer = AnchorReplayer;
        for (index, step) in skill.steps.iter().enumerate() {
            let stop = |reason| {
                Ok(SkillOutcome::Stopped {
                    step: index,
                    reason,
                })
            };
            let (snapshot, resolution) =
                self.resolve_skill_step(&replayer, step, parameters, self.timeout);
            let action = match resolution {
                ReplayResolution::Check(true) => continue,
                ReplayResolution::Check(false) => {
                    self.show_hint(HintKind::Result, "Skill stopped: postcondition failed.");
                    return stop(SkillStop::PostconditionFailed);
                }
                ReplayResolution::Unresolved => {
                    self.show_hint(HintKind::Result, "Skill stopped: target unresolved.");
                    return stop(SkillStop::Unresolved);
                }
                ReplayResolution::Action(action) => action,
            };
            let report = self.execute_action(action, &snapshot, false, io);
            let reason = match report {
                StepReport::Completed {
                    verification: Verification::Verified,
                    ..
                } => continue,
                StepReport::Completed {
                    verification: Verification::Unknown,
                    ..
                } => SkillStop::Unverified,
                StepReport::NeedsConfirmation(impact) => SkillStop::NeedsConfirmation(impact),
                StepReport::Blocked => SkillStop::Blocked,
                StepReport::ActionFailed(error) => SkillStop::ActionFailed(error),
                StepReport::Unmatched { .. } | StepReport::Ambiguous => SkillStop::Unresolved,
            };
            return stop(reason);
        }
        self.show_hint(HintKind::Result, &format!("Skill '{name}' completed."));
        Ok(SkillOutcome::Completed)
    }

    pub fn read_ocr(&mut self, region: Region) -> Result<Vec<(Region, String)>, String> {
        self.ocr
            .read_region(region)
            .map(|lines| {
                lines
                    .into_iter()
                    .map(|line| (line.region, line.text))
                    .collect()
            })
            .map_err(|_| {
                "Windows OCR is unavailable (requires an interactive Windows desktop with an installed OCR language)"
                    .into()
            })
    }

    pub fn run_spoken_request(&mut self, transcript: &str, io: &mut dyn UserIo) -> ExitCode {
        if let Some(request) = spoken_skill_request(transcript) {
            let outcome = self.run_spoken_skill(request, io);
            return self.finish_one_shot(outcome);
        }
        let resolver = SpeechResolver::default();
        let mut remaining = transcript.trim();
        while !remaining.is_empty() {
            let before = self.driver.snapshot();
            let (clause, tail) = next_clause(remaining, &before);
            let report = self.run_with_resolver(clause, &resolver, &before, io);
            self.print_report(&report, io);
            if !is_verified(&report) {
                return self.finish_one_shot(false);
            }
            remaining = tail;
        }
        self.finish_one_shot(true)
    }

    fn run_spoken_skill(&mut self, request: &str, io: &mut dyn UserIo) -> bool {
        let Some((name, mut rest)) = split_spoken_keyword(request, "with") else {
            return self.replay_spoken_skill(request, &[], io);
        };
        let mut parameters = Vec::new();
        loop {
            let next = split_spoken_keyword(rest, "with");
            let parameter = next.map_or(rest, |(parameter, _)| parameter);
            let Some((key, value)) = split_spoken_keyword(parameter, "as") else {
                io.eprintln("Say “run skill <name> with <parameter> as <value>”.");
                return false;
            };
            if key.is_empty() || value.is_empty() {
                io.eprintln("Say “run skill <name> with <parameter> as <value>”.");
                return false;
            }
            parameters.push((key, value));
            match next {
                Some((_, tail)) => rest = tail,
                None => break,
            }
        }
        self.replay_spoken_skill(name, &parameters, io)
    }

    fn replay_spoken_skill(
        &mut self,
        spoken_name: &str,
        spoken_parameters: &[(&str, &str)],
        io: &mut dyn UserIo,
    ) -> bool {
        let name = spoken_identifier(spoken_name);
        let names = self.skills.names();
        let mut matches = names
            .into_iter()
            .filter(|saved| spoken_identifier(saved) == name);
        let Some(saved_name) = matches.next() else {
            io.eprintln("No saved skill matches that name.");
            return false;
        };
        if matches.next().is_some() {
            io.eprintln("More than one saved skill matches that name.");
            return false;
        }
        let saved_name = saved_name.to_owned();
        let skill = self
            .skills
            .find(&saved_name)
            .expect("name from skills store");
        let mut parameters = Vec::new();
        for (key, value) in spoken_parameters {
            let normalized = spoken_identifier(key);
            let mut matching = skill.steps.iter().filter_map(|step| match step {
                SkillStep::SetFromParameter { parameter, .. }
                | SkillStep::AppendFromParameter { parameter, .. }
                    if spoken_identifier(parameter) == normalized =>
                {
                    Some(parameter)
                }
                _ => None,
            });
            let Some(parameter) = matching.next() else {
                io.eprintln("No parameter in the saved skill matches that name.");
                return false;
            };
            if matching.any(|other| other != parameter) {
                io.eprintln("More than one parameter matches that name.");
                return false;
            }
            parameters.push((parameter.clone(), *value));
        }
        let parameters: Vec<_> = parameters
            .iter()
            .map(|(key, value)| (key.as_str(), *value))
            .collect();
        self.report_skill_replay(&saved_name, &parameters, io)
    }

    fn report_skill_replay(
        &mut self,
        name: &str,
        parameters: &[(&str, &str)],
        io: &mut dyn UserIo,
    ) -> bool {
        let name_label = sanitize_for_terminal(name);
        match self.run_skill(name, parameters, io) {
            Ok(SkillOutcome::Completed) => {
                io.println(&format!("Skill '{name_label}' completed."));
                true
            }
            Ok(SkillOutcome::Stopped { step, reason }) => {
                io.eprintln(&format!(
                    "Skill '{name_label}' stopped at step {}: {reason:?}",
                    step + 1
                ));
                false
            }
            Err(error) => {
                io.eprintln(&sanitize_for_terminal(&error));
                false
            }
        }
    }

    fn finish_one_shot(&mut self, verified: bool) -> ExitCode {
        self.overlay.hide();
        if verified || self.driver.is_simulated() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }

    pub fn run_script(
        &mut self,
        lines: impl IntoIterator<Item = impl AsRef<str>>,
        io: &mut dyn UserIo,
    ) -> ExitCode {
        for line in lines {
            let trimmed = line.as_ref().trim();
            if trimmed.is_empty() {
                continue;
            }
            if matches!(trimmed, ":quit" | ":exit" | "quit" | "exit") {
                break;
            }
            if trimmed.starts_with(':') {
                self.handle_meta_command(trimmed, io);
                continue;
            }
            let report = self.run_command(trimmed, io);
            self.print_report(&report, io);
        }
        self.overlay.hide();
        ExitCode::SUCCESS
    }

    fn handle_meta_command(&mut self, line: &str, io: &mut dyn UserIo) {
        let owned = match split_meta_args(line) {
            Ok(parts) => parts,
            Err(error) => {
                io.eprintln(&error);
                return;
            }
        };
        let parts: Vec<&str> = owned.iter().map(String::as_str).collect();
        match parts.as_slice() {
            [":inspect"] | [":elements"] => self.cmd_inspect(io),
            [":target", kind, rest @ ..] => self.cmd_target(kind, rest, io),
            [":url", url] => {
                self.overlay.hide();
                match self.driver.navigate(url) {
                    Ok(landed) => {
                        io.println(&format!("Navigated to {}", sanitize_for_terminal(&landed)))
                    }
                    Err(error) => io.eprintln(&format!("Navigation failed: {error}")),
                }
            }
            [":screenshot", path] => match self.driver.screenshot_png() {
                Ok(bytes) => match fs::write(path, bytes) {
                    Ok(()) => io.println(&format!("Saved screenshot to {path}")),
                    Err(error) => io.eprintln(&format!("Could not write {path}: {error}")),
                },
                Err(error) => io.eprintln(&format!("Screenshot failed: {error}")),
            },
            [":ocr", x, y, w, h] => match parse_region(x, y, w, h) {
                Ok(region) => match self.read_ocr(region) {
                    Ok(lines) if lines.is_empty() => io.println("OCR: no text recognized."),
                    Ok(lines) => {
                        for (rect, text) in lines {
                            io.println(&format!(
                                "OCR [{},{},{}x{}]: {}",
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                                sanitize_for_terminal(&text)
                            ));
                        }
                    }
                    Err(error) => io.eprintln(&error),
                },
                Err(error) => io.eprintln(&error),
            },
            [":record", "start", name, params @ ..] => {
                let parsed = match parse_kv_pairs(params) {
                    Ok(pairs) => pairs,
                    Err(error) => {
                        io.eprintln(&error);
                        return;
                    }
                };
                match self.recorder.start(name) {
                    Ok(()) => {
                        self.record_params = parsed;
                        io.println(&format!(
                            "Recording skill '{name}'. Run verified commands, then :record finish."
                        ));
                    }
                    Err(_) => io.eprintln(
                        "Cannot start recording (already recording or invalid skill name).",
                    ),
                }
            }
            [":record", "finish"] => match self.recorder.finish() {
                Ok(skill) => {
                    let skill_name = skill.name.clone();
                    let steps = skill.steps.len();
                    self.record_params.clear();
                    if self.skills.find(&skill_name).is_some() {
                        let overwrite = io
                            .confirm(&format!(
                                "Skill '{skill_name}' already exists. Overwrite it?"
                            ))
                            .unwrap_or(false);
                        if !overwrite {
                            io.println(&format!(
                                "Kept existing skill '{skill_name}'; discarded recording."
                            ));
                            return;
                        }
                    }
                    self.skills.save(skill);
                    if let Some(error) = self.skills.take_write_error() {
                        io.eprintln(&format!(
                            "Recorded '{skill_name}' in memory, but failed to write {}: {error}",
                            self.skills.path().display()
                        ));
                    } else {
                        io.println(&format!(
                            "Saved skill '{skill_name}' ({steps} step(s)) to {}.",
                            self.skills.path().display()
                        ));
                    }
                }
                Err(_) => io.eprintln(
                    "Nothing to save (start recording and complete at least one verified step first).",
                ),
            },
            [":skills"] => {
                let names = self.skills.names();
                if names.is_empty() {
                    io.println("No skills saved yet.");
                } else {
                    io.println(&format!("Saved skills: {}", names.join(", ")));
                }
            }
            [":skill", "run", name, params @ ..] => {
                let parsed = match parse_kv_pairs(params) {
                    Ok(pairs) => pairs,
                    Err(error) => {
                        io.eprintln(&error);
                        return;
                    }
                };
                let refs: Vec<(&str, &str)> = parsed
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                self.report_skill_replay(name, &refs, io);
            }
            [":brain", rest @ ..] => self.cmd_brain(rest, io),
            _ => io.eprintln(&format!(
                "Unknown script command '{line}'."
            )),
        }
    }

    fn cmd_inspect(&mut self, io: &mut dyn UserIo) {
        let snapshot = self.driver.snapshot();
        if let Some(url) = self.driver.current_url() {
            io.println(&format!(
                "Target: {} ({}) | quality: {:?} | elements: {}",
                self.driver.label(),
                sanitize_for_terminal(&url),
                snapshot.quality,
                snapshot.elements.len()
            ));
        } else {
            io.println(&format!(
                "Target: {} | quality: {:?} | elements: {}",
                self.driver.label(),
                snapshot.quality,
                snapshot.elements.len()
            ));
        }
        let mut counts = HashMap::new();
        let mut unique = Vec::new();
        let mut blanks = 0;
        for element in &snapshot.elements {
            if element.name.trim().is_empty() {
                blanks += 1;
                continue;
            }
            let key = (role_label(element.role), element.name.as_str());
            let count = counts.entry(key).or_insert(0);
            if *count == 0 && unique.len() < INSPECT_LIMIT {
                unique.push(key);
            }
            *count += 1;
        }
        for (idx, (role, name)) in unique.iter().enumerate() {
            let count = counts[&(*role, *name)];
            let duplicates = if count > 1 {
                format!(" ({count} matches)")
            } else {
                String::new()
            };
            io.println(&format!(
                "  {}. [{role}] \"{}\"{duplicates}",
                idx + 1,
                sanitize_for_terminal(name)
            ));
        }
        io.println(&format!(
            "Showing {} of {} unique named entries ({} named elements, {} blank names filtered).",
            unique.len(),
            counts.len(),
            snapshot.elements.len() - blanks,
            blanks
        ));
    }

    fn cmd_target(&mut self, kind: &str, rest: &[&str], io: &mut dyn UserIo) {
        let kind_lower = kind.to_ascii_lowercase();
        if matches!(kind_lower.as_str(), "chrome" | "edge") && self.driver.label() == kind_lower {
            if let Some(url) = rest.first() {
                match self.driver.navigate(url) {
                    Ok(landed) => {
                        io.println(&format!("Navigated to {}", sanitize_for_terminal(&landed)));
                    }
                    Err(error) => io.eprintln(&format!("Navigation failed: {error}")),
                }
            } else {
                io.println(&format!("Already using target {kind_lower}."));
            }
            return;
        }
        let spec = match kind_lower.as_str() {
            "fixture" => TargetSpec::Fixture,
            "chrome" => TargetSpec::Chrome {
                url: rest.first().map(|s| (*s).to_string()),
                headless: false,
                profile_dir: None,
            },
            "edge" => TargetSpec::Edge {
                url: rest.first().map(|s| (*s).to_string()),
                headless: false,
                profile_dir: None,
            },
            "cdp" => {
                let Some(endpoint) = rest.first() else {
                    io.eprintln("Usage: :target cdp <http://127.0.0.1:PORT> [url]");
                    return;
                };
                TargetSpec::Cdp {
                    endpoint: (*endpoint).to_string(),
                    url: rest.get(1).map(|s| (*s).to_string()),
                }
            }
            "desktop" => {
                let pid = match rest.first() {
                    Some(raw) => match raw.parse::<u32>() {
                        Ok(pid) => Some(pid),
                        Err(_) => {
                            io.eprintln(&format!("Invalid PID: {raw}"));
                            return;
                        }
                    },
                    None => None,
                };
                TargetSpec::Desktop { pid }
            }
            other => {
                io.eprintln(&format!(
                    "Unknown target '{other}'. Expected fixture, chrome, edge, cdp, or desktop."
                ));
                return;
            }
        };
        match connect_target(&spec) {
            Ok(driver) => {
                let label = driver.label().to_string();
                self.driver = driver;
                io.println(&format!("Switched target to {label}."));
            }
            Err(error) => io.eprintln(&format!("Could not switch target: {error}")),
        }
    }

    fn cmd_brain(&mut self, args: &[&str], io: &mut dyn UserIo) {
        match args {
            [] | ["status"] => {
                io.println(&format!("Brain mode: {:?}", self.brain.mode()));
            }
            ["off"] | ["disabled"] => {
                self.brain = Box::new(ProviderBrain::default());
                io.println("Brain disabled ($0 deterministic mode).");
            }
            ["local", provider, model, addr @ ..] => {
                let addr = match addr.first() {
                    Some(raw) => match raw.parse() {
                        Ok(parsed) => Some(parsed),
                        Err(_) => {
                            io.eprintln(&format!("Invalid address '{raw}' (expected HOST:PORT)."));
                            return;
                        }
                    },
                    None => None,
                };
                let spec = format!("local:{provider}:{model}");
                match parse_brain_spec(&spec, addr)
                    .and_then(|cfg| {
                        ProviderBrain::new(cfg, self.credentials.clone())
                            .map_err(|err| format!("invalid brain config: {err:?}"))
                    }) {
                    Ok(brain) => {
                        self.brain = Box::new(brain);
                        io.println(&format!("Enabled local CPU brain ({provider}:{model})."));
                    }
                    Err(error) => io.eprintln(&error),
                }
            }
            ["byok", provider, model] => {
                io.println(REMOTE_PRIVACY_WARNING);
                match io.confirm(&format!(
                    "Enable remote BYOK provider '{provider}' with model '{model}'?"
                )) {
                    Ok(true) => {}
                    Ok(false) => {
                        io.println("Remote BYOK provider not enabled.");
                        return;
                    }
                    Err(error) => {
                        io.eprintln(&format!("Confirmation error: {error}"));
                        return;
                    }
                }
                let spec = format!("byok:{provider}:{model}");
                match parse_brain_spec(&spec, None).and_then(|cfg| {
                    ProviderBrain::new(cfg, self.credentials.clone())
                        .map_err(|err| format!("invalid brain config: {err:?}"))
                }) {
                    Ok(brain) => {
                        self.brain = Box::new(brain);
                        io.println(&format!("Enabled remote BYOK brain ({provider}:{model})."));
                    }
                    Err(error) => io.eprintln(&error),
                }
            }
            ["key", "set", provider, env_var] => match parse_byok_provider(provider) {
                Ok(parsed) => match std::env::var(env_var) {
                    Ok(key) => match self.credentials.set_api_key(parsed, key.trim()) {
                        Ok(()) => io.println(&format!(
                            "Stored API key for {provider} from env {env_var} (provider stays disabled until enabled via :brain byok)."
                        )),
                        Err(error) => io.eprintln(&format!("Failed to store API key: {error:?}")),
                    },
                    Err(_) => io.eprintln(&format!(
                        "Environment variable '{env_var}' is not set. Export the key in your shell so it is not echoed here."
                    )),
                },
                Err(error) => io.eprintln(&error),
            },
            ["key", "remove", provider] => match parse_byok_provider(provider) {
                Ok(parsed) => match self.credentials.remove_api_key(parsed) {
                    Ok(()) => io.println(&format!("Removed API key for {provider}.")),
                    Err(error) => io.eprintln(&format!("Failed to remove API key: {error:?}")),
                },
                Err(error) => io.eprintln(&error),
            },
            _ => io.eprintln(
                "Usage: :brain status | off | local <ollama|lmstudio> <model> [host:port] | byok <provider> <model> | key set <provider> <ENV_VAR> | key remove <provider>",
            ),
        }
    }

    fn suggest_with_brain(&mut self, command: &str, snapshot: &Snapshot) -> Option<Action> {
        let mode = self.brain.mode();
        if mode == BrainMode::Disabled || snapshot.quality == TreeQuality::Unavailable {
            return None;
        }
        let redacted_command;
        let redacted_elements: Vec<Element>;
        let (cmd_ref, elem_slice): (&str, &[Element]) = if mode == BrainMode::RemoteOptIn {
            redacted_command = redact_for_remote(command);
            redacted_elements = snapshot
                .elements
                .iter()
                .map(|element| Element {
                    reference: element.reference,
                    role: element.role,
                    name: redact_for_remote(&element.name),
                })
                .collect();
            (&redacted_command, &redacted_elements)
        } else {
            (command, &snapshot.elements)
        };
        self.brain.suggest(DecisionContext {
            command: cmd_ref,
            changed_elements: elem_slice,
        })
    }

    fn execute_action(
        &mut self,
        action: Action,
        before: &Snapshot,
        used_brain: bool,
        io: &mut dyn UserIo,
    ) -> StepReport {
        let proposal = Proposal {
            action,
            impact: Impact::Routine,
        };
        let (proposal, target) = match assess_resolved_target(
            before,
            proposal,
            used_brain || !self.driver.is_simulated(),
        ) {
            Ok(resolved) => resolved,
            Err(error) => return StepReport::ActionFailed(error),
        };
        let target_name = target.name.clone();
        match self.safety.assess(&proposal) {
            Decision::Allow => {}
            Decision::Block => {
                self.show_hint(
                    HintKind::Result,
                    &format!(
                        "Blocked by safety policy: '{}'",
                        sanitize_for_terminal(&target_name)
                    ),
                );
                return StepReport::Blocked;
            }
            Decision::Confirm(impact) => {
                let op_desc = describe_operation(&proposal.action.operation, &target_name);
                self.show_hint(
                    HintKind::ConfirmationRequired,
                    &format!("Confirm ({impact:?}): {op_desc}"),
                );
                let preview = confirmation_value_preview(&proposal.action.operation);
                let approved = io
                    .confirm(&format!(
                        "Safety confirmation required ({impact:?}) to {op_desc}{preview}. Proceed?"
                    ))
                    .unwrap_or(false);
                if !approved {
                    self.show_hint(HintKind::Result, "Action cancelled.");
                    return StepReport::NeedsConfirmation(impact);
                }
            }
        }

        let op_desc = describe_operation(&proposal.action.operation, &target_name);
        self.show_hint(HintKind::Progress, &format!("Running: {op_desc}"));

        self.driver.discard_pending();
        let receipt = match self.driver.execute(&proposal.action, self.route) {
            Ok(receipt) => receipt,
            Err(error) => {
                self.show_hint(HintKind::Result, &format!("Action failed: {error:?}"));
                return StepReport::ActionFailed(error);
            }
        };
        let verification = EventVerifier.verify(
            receipt,
            &mut DriverEvents(self.driver.as_mut()),
            self.timeout,
        );

        let recorded = if verification == Verification::Verified && self.recorder.is_recording() {
            let after = self.driver.snapshot();
            let param_refs: Vec<(&str, &str)> = self
                .record_params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            capture_verified(
                &mut self.recorder,
                &proposal.action,
                verification,
                before,
                &after,
                &param_refs,
            )
            .unwrap_or(false)
        } else {
            false
        };

        let result_hint = match verification {
            Verification::Verified => format!("Verified: {op_desc}"),
            Verification::Unknown => format!("Could not verify: {op_desc}"),
        };
        self.show_hint(HintKind::Result, &result_hint);

        StepReport::Completed {
            verification,
            target_name,
            operation: proposal.action.operation,
            simulated: self.driver.is_simulated(),
            recorded,
            used_brain,
        }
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
            let snapshot = self.driver.snapshot();
            let resolution = replayer.resolve_step(step, &snapshot, parameters);
            let now = Instant::now();
            if resolution != ReplayResolution::Check(false) || now >= deadline {
                return (snapshot, resolution);
            }
            thread::sleep(POSTCONDITION_POLL.min(deadline - now));
        }
    }

    fn show_hint(&mut self, kind: HintKind, text: &str) {
        self.overlay.show(Hint { kind, text });
    }

    fn print_report(&self, report: &StepReport, io: &mut dyn UserIo) {
        match report {
            StepReport::Completed {
                verification: Verification::Verified,
                target_name,
                operation,
                simulated: true,
                ..
            } => {
                io.println(&format!(
                    "Verified: {} (simulated; no desktop changes).",
                    describe_past_tense(operation, target_name)
                ));
            }
            StepReport::Completed {
                verification: Verification::Verified,
                target_name,
                operation,
                simulated: false,
                recorded,
                used_brain,
            } => {
                let mut suffix = String::new();
                if *used_brain {
                    suffix.push_str(" [brain]");
                }
                if *recorded {
                    suffix.push_str(" [recorded]");
                }
                io.println(&format!(
                    "Verified: {}.{suffix}",
                    describe_past_tense(operation, target_name)
                ));
            }
            StepReport::Completed {
                verification: Verification::Unknown,
                target_name,
                operation,
                ..
            } => {
                io.println(&format!(
                    "Could not verify: {}. Check the target before retrying.",
                    describe_operation(operation, target_name)
                ));
            }
            StepReport::Unmatched { tree_quality } => {
                if *tree_quality != TreeQuality::Usable {
                    io.println(&format!(
                        "Unmatched (tree quality: {tree_quality:?}). Try :inspect or :ocr <x> <y> <w> <h>."
                    ));
                } else {
                    io.println(
                        "Unmatched: no accessible control matched that command. Try :inspect.",
                    );
                }
            }
            StepReport::Ambiguous => {
                io.println(
                    "Ambiguous: multiple controls matched. Use a more specific name or :inspect.",
                );
            }
            StepReport::NeedsConfirmation(impact) => {
                io.println(&format!(
                    "Stopped: confirmation required ({impact:?}) and not approved."
                ));
            }
            StepReport::Blocked => {
                io.println("Blocked: action vetoed by safety policy.");
            }
            StepReport::ActionFailed(error) => {
                io.eprintln(&format!("Action failed: {error:?}"));
            }
        }
    }
}

pub(super) fn spoken_skill_request(transcript: &str) -> Option<&str> {
    let (run, rest) = transcript.trim().split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    let (skill, request) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (run.eq_ignore_ascii_case("run") && skill.eq_ignore_ascii_case("skill"))
        .then_some(request.trim())
}

fn split_spoken_keyword<'a>(text: &'a str, keyword: &str) -> Option<(&'a str, &'a str)> {
    let mut start = 0;
    for part in text.split_inclusive(char::is_whitespace) {
        if part.trim_end().eq_ignore_ascii_case(keyword) {
            return Some((text[..start].trim(), text[start + part.len()..].trim()));
        }
        start += part.len();
    }
    None
}

fn spoken_identifier(name: &str) -> String {
    normalize_name(&name.replace(['_', '-'], " "))
}

fn is_verified(report: &StepReport) -> bool {
    matches!(
        report,
        StepReport::Completed {
            verification: Verification::Verified,
            ..
        }
    )
}

/// Redacts obvious personal/secret tokens before sending text to an opt-in remote Brain.
pub fn redact_for_remote(input: &str) -> String {
    input
        .split_whitespace()
        .map(redact_token)
        .collect::<Vec<_>>()
        .join(" ")
}

fn redact_token(token: &str) -> String {
    if let Some((prefix, value)) = token.split_once('=') {
        let redacted_value = redact_atom(value);
        if redacted_value != value {
            return format!("{prefix}={redacted_value}");
        }
    }
    if let Some((prefix, value)) = token.split_once(':') {
        let redacted_value = redact_atom(value);
        if redacted_value != value {
            return format!("{prefix}:{redacted_value}");
        }
    }
    redact_atom(token).to_string()
}

fn redact_atom(token: &str) -> &str {
    let trimmed = token.trim_matches(|c: char| {
        !c.is_alphanumeric() && c != '@' && c != '-' && c != '_' && c != '.'
    });
    if trimmed.contains('@') && trimmed.contains('.') {
        "[REDACTED_EMAIL]"
    } else if trimmed.starts_with("sk-")
        || trimmed.starts_with("AIza")
        || trimmed.starts_with("ghp_")
        || trimmed.starts_with("xoxb-")
        || trimmed.contains("sk-")
        || trimmed.contains("AIza")
        || trimmed.contains("ghp_")
    {
        "[REDACTED_KEY]"
    } else if trimmed.chars().filter(|c| c.is_ascii_digit()).count() >= 12 {
        "[REDACTED_NUMBER]"
    } else {
        token
    }
}

/// Escapes terminal control characters in untrusted UI labels, URLs, or OCR output.
pub fn sanitize_for_terminal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control()
            || matches!(
                ch,
                '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        {
            for escaped in ch.escape_default() {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Splits a meta-command line while respecting single- and double-quoted arguments.
pub fn split_meta_args(line: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
                in_token = true;
            }
            None if ch == '"'
                || (ch == '\''
                    && current
                        .chars()
                        .last()
                        .is_none_or(|prev| !prev.is_alphanumeric())) =>
            {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    args.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unterminated quote in command".into());
    }
    if in_token {
        args.push(current);
    }
    Ok(args)
}

pub fn build_provider_brain(
    config: &CliConfig,
    credentials: CredentialStore,
    io: &mut dyn UserIo,
) -> Result<Box<dyn Brain>, String> {
    if matches!(
        config.brain,
        ProviderConfig::Byok { .. } | ProviderConfig::ChatGpt { .. }
    ) {
        io.eprintln(REMOTE_PRIVACY_WARNING);
    }
    ProviderBrain::new(config.brain.clone(), credentials)
        .map(|brain| Box::new(brain) as Box<dyn Brain>)
        .map_err(|error| format!("invalid brain configuration: {error:?}"))
}

fn describe_operation(operation: &Operation, target_name: &str) -> String {
    let target_name = sanitize_for_terminal(target_name);
    match operation {
        Operation::Invoke => format!("invoke '{target_name}'"),
        Operation::SetValue(value) if value.is_empty() => format!("clear '{target_name}'"),
        Operation::SetValue(_) => format!("set value in '{target_name}'"),
        Operation::Append(_) | Operation::AppendSpoken(_) => format!("append to '{target_name}'"),
        Operation::Toggle => format!("toggle '{target_name}'"),
        Operation::Select => format!("select '{target_name}'"),
        Operation::Scroll { lines } => format!("scroll '{target_name}' by {lines} lines"),
    }
}

fn confirmation_value_preview(operation: &Operation) -> String {
    const MAX_VALUE_CHARS: usize = 80;

    let (preposition, value) = match operation {
        Operation::SetValue(value) => ("to", value),
        Operation::Append(value) | Operation::AppendSpoken(value) => ("with", value),
        _ => return String::new(),
    };
    if value.is_empty() {
        return String::new();
    }
    let mut chars = value.chars();
    let prefix: String = chars.by_ref().take(MAX_VALUE_CHARS).collect();
    let marker = if chars.next().is_some() {
        " [truncated]"
    } else {
        ""
    };
    let escaped = sanitize_for_terminal(&prefix.replace('\\', "\\\\").replace('"', "\\\""));
    format!(" {preposition} \"{escaped}\"{marker}")
}

fn describe_past_tense(operation: &Operation, target_name: &str) -> String {
    let target_name = sanitize_for_terminal(target_name);
    match operation {
        Operation::Invoke => format!("invoked {target_name}"),
        Operation::SetValue(value) if value.is_empty() => format!("cleared {target_name}"),
        Operation::SetValue(_) => format!("updated {target_name}"),
        Operation::Append(_) | Operation::AppendSpoken(_) => format!("appended to {target_name}"),
        Operation::Toggle => format!("toggled {target_name}"),
        Operation::Select => format!("selected {target_name}"),
        Operation::Scroll { lines } => format!("scrolled {target_name} ({lines} lines)"),
    }
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::Button => "button",
        Role::Edit => "edit",
        Role::Checkbox => "checkbox",
        Role::Document => "document",
        Role::Other => "other",
    }
}

fn parse_region(x: &str, y: &str, w: &str, h: &str) -> Result<Region, String> {
    let x = x.parse::<i32>().map_err(|_| format!("invalid x: {x}"))?;
    let y = y.parse::<i32>().map_err(|_| format!("invalid y: {y}"))?;
    let width = w
        .parse::<u32>()
        .map_err(|_| format!("invalid width: {w}"))?;
    let height = h
        .parse::<u32>()
        .map_err(|_| format!("invalid height: {h}"))?;
    Ok(Region {
        x,
        y,
        width,
        height,
    })
}

fn parse_kv_pairs(raw: &[&str]) -> Result<Vec<(String, String)>, String> {
    let mut pairs = Vec::with_capacity(raw.len());
    for item in raw {
        let Some((key, value)) = item.split_once('=') else {
            return Err(format!("invalid parameter '{item}' (expected key=value)"));
        };
        if key.trim().is_empty() {
            return Err(format!("parameter key must not be empty in '{item}'"));
        }
        pairs.push((key.trim().to_string(), value.to_string()));
    }
    Ok(pairs)
}
