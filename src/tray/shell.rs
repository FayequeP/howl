use std::{fs, io, path::Path, time::Duration};
use zipline::{
    actions::{FixtureExecutor, contract::Operation},
    brain::contract::BrainMode,
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    safety::{
        FixedPolicy,
        contract::{Decision, Impact, Proposal, SafetyGate},
    },
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
};

pub const MODES: [BrainMode; 3] = [
    BrainMode::Disabled,
    BrainMode::LocalCpu,
    BrainMode::RemoteOptIn,
];

fn mode_key(mode: BrainMode) -> &'static str {
    match mode {
        BrainMode::Disabled => "disabled",
        BrainMode::LocalCpu => "local-cpu",
        BrainMode::RemoteOptIn => "remote-opt-in",
    }
}

pub fn mode_label(mode: BrainMode) -> &'static str {
    match mode {
        BrainMode::Disabled => "Off (rules only)",
        BrainMode::LocalCpu => "Local CPU (not installed)",
        BrainMode::RemoteOptIn => "Remote (not connected)",
    }
}

pub fn preference_on_open(
    already_open: bool,
    path: Option<&Path>,
) -> Option<(BrainMode, &'static str)> {
    if already_open {
        return None;
    }
    Some(match path.map(load_preference) {
        Some(Ok(mode)) => (mode, ""),
        Some(Err(_)) => (BrainMode::Disabled, "Could not read preference. Using Off."),
        None => (BrainMode::Disabled, "Local settings folder unavailable."),
    })
}

fn load_preference(path: &Path) -> io::Result<BrainMode> {
    let value = match fs::read_to_string(path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BrainMode::Disabled),
        Err(error) => return Err(error),
    };
    MODES
        .into_iter()
        .find(|&mode| value.trim() == mode_key(mode))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown provider preference"))
}

pub fn save_preference(path: &Path, mode: BrainMode) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&temporary, mode_key(mode)).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub struct Confirmation<'a> {
    pub impact: Impact,
    pub target: &'a str,
    pub operation: &'a Operation,
}

struct ConfirmingGate<'a, F> {
    policy: &'a dyn SafetyGate,
    snapshot: &'a Snapshot,
    confirm: F,
}

impl<F: Fn(Confirmation<'_>) -> bool> SafetyGate for ConfirmingGate<'_, F> {
    fn assess(&self, proposal: &Proposal) -> Decision {
        let decision = self.policy.assess(proposal);
        if let Decision::Confirm(impact) = decision
            && let Some(element) = self
                .snapshot
                .elements
                .iter()
                .find(|element| element.reference == proposal.action.target)
            && (self.confirm)(Confirmation {
                impact,
                target: &element.name,
                operation: &proposal.action.operation,
            })
        {
            return Decision::Allow;
        }
        decision
    }
}

fn demo_snapshot() -> Snapshot {
    Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: [(1, "Save"), (2, "Delete"), (3, "Run as administrator")]
            .into_iter()
            .map(|(id, name)| Element {
                reference: ElementRef { snapshot: 1, id },
                role: Role::Button,
                name: name.into(),
            })
            .collect(),
    }
}

/// Words the demo's spoken commands can use, for biasing speech recognition.
#[cfg(windows)]
pub fn demo_vocabulary() -> Vec<String> {
    zipline::commands::vocabulary(&demo_snapshot())
}

pub fn run_demo(command: &str, confirm: impl Fn(Confirmation<'_>) -> bool) -> StepOutcome {
    let snapshot = demo_snapshot();
    let mut reader = FixtureUi::new(snapshot.clone(), []);
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let gate = ConfirmingGate {
        policy: &FixedPolicy,
        snapshot: &snapshot,
        confirm,
    };
    Engine {
        reader: &mut reader,
        events: &mut events,
        commands: &Grammar,
        safety: &gate,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    }
    .run_step(command, Duration::from_millis(200))
}

const ECHO_LIMIT: usize = 40;

/// The result line names the command it answers, so repeating a command (or a misheard
/// one) still shows what ran.
pub fn step_status(command: &str, outcome: StepOutcome) -> String {
    echo(command, outcome_status(outcome))
}

fn echo(command: &str, status: &str) -> String {
    let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
    let command = match command.char_indices().nth(ECHO_LIMIT) {
        Some((end, _)) => format!("{}…", command[..end].trim_end()),
        None => command,
    };
    format!("“{command}”: {status}")
}

fn outcome_status(outcome: StepOutcome) -> &'static str {
    match outcome {
        StepOutcome::Completed(Verification::Verified) => "Verified — no desktop changes.",
        StepOutcome::Completed(Verification::Unknown) => "No evidence that the action succeeded.",
        StepOutcome::Unmatched => "No match. Try click save or click delete.",
        StepOutcome::Ambiguous => "More than one target matched. Be more specific.",
        StepOutcome::NeedsConfirmation(_) => "Canceled — nothing ran.",
        StepOutcome::Blocked => "Blocked by the safety policy.",
        StepOutcome::ActionFailed(_) => "The step could not run.",
    }
}

#[cfg(windows)]
pub fn voice_status(heard: &str, outcome: StepOutcome) -> String {
    match outcome {
        StepOutcome::NeedsConfirmation(_) => echo(
            heard,
            "This needs confirmation. Type the command to review it.",
        ),
        _ => step_status(heard, outcome),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn runs_routine_steps_without_prompting_and_does_not_guess() {
        fn unexpected(_: Confirmation<'_>) -> bool {
            panic!("this command should not require confirmation");
        }
        assert_eq!(
            run_demo("click save", unexpected),
            StepOutcome::Completed(Verification::Verified)
        );
        assert_eq!(
            run_demo("click missing", unexpected),
            StepOutcome::Unmatched
        );
        assert_eq!(
            run_demo("click run as administrator", unexpected),
            StepOutcome::Blocked
        );
    }

    #[test]
    fn confirms_the_resolved_action_and_does_not_remember_approval() {
        assert_eq!(
            run_demo("click delete", |prompt| {
                assert_eq!(prompt.impact, Impact::Delete);
                assert_eq!(prompt.target, "Delete");
                assert_eq!(prompt.operation, &Operation::Invoke);
                true
            }),
            StepOutcome::Completed(Verification::Verified)
        );
        assert_eq!(
            run_demo("click delete", |_| false),
            StepOutcome::NeedsConfirmation(Impact::Delete)
        );
    }

    #[test]
    fn result_line_echoes_the_command_it_answers() {
        assert_eq!(
            step_status(
                "  click   save ",
                StepOutcome::Completed(Verification::Verified)
            ),
            "“click save”: Verified — no desktop changes."
        );
        assert_eq!(
            step_status("click to leave", StepOutcome::Unmatched),
            "“click to leave”: No match. Try click save or click delete."
        );
        let long = step_status(&"click ".repeat(20), StepOutcome::Unmatched);
        assert!(long.starts_with("“click click click"), "{long}");
        assert!(long.contains("…”: No match."), "{long}");
        assert!(long.chars().count() < 100, "{long}");
    }

    #[cfg(windows)]
    #[test]
    fn spoken_result_names_what_was_heard() {
        assert_eq!(
            voice_status("click save", StepOutcome::Completed(Verification::Verified)),
            "“click save”: Verified — no desktop changes."
        );
        let delete = run_demo("click delete", |_| false);
        assert_eq!(
            voice_status("click delete", delete),
            "“click delete”: This needs confirmation. Type the command to review it."
        );
        assert!(demo_vocabulary().iter().any(|word| word == "delete"));
    }

    #[test]
    fn saves_and_replaces_preferences_and_rejects_bad_data() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("zipline-{}-{unique}", std::process::id()));
        let path = directory.join("provider");
        assert_eq!(load_preference(&path).unwrap(), BrainMode::Disabled);
        for mode in MODES {
            save_preference(&path, mode).unwrap();
            assert_eq!(load_preference(&path).unwrap(), mode);
            assert_eq!(preference_on_open(true, Some(&path)), None);
            assert_eq!(preference_on_open(false, Some(&path)), Some((mode, "")));
        }
        fs::write(&path, "unrecognized").unwrap();
        assert_eq!(
            load_preference(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
