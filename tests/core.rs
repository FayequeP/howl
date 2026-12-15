use std::{env, fs, path::PathBuf, process::Command, time::Duration};
use zipline::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::{
        Grammar,
        contract::{CommandResolver, Resolution},
        speech::SpeechResolver,
    },
    core::contract::{Engine, StepOutcome},
    safety::{
        AuditedPolicy, FixedPolicy,
        contract::{Decision, Impact, Proposal, SafetyGate},
    },
    uia::{
        FixtureEventSink, FixtureUi,
        contract::{
            ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents,
            UiReader,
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

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("zipline-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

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
    fn is_simulated(&self) -> bool {
        true
    }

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

struct Snapshots(std::vec::IntoIter<Snapshot>);

impl UiReader for Snapshots {
    fn snapshot(&mut self) -> Snapshot {
        self.0
            .next()
            .expect("a later clause should not run after a stop")
    }
}

#[test]
fn spoken_compound_refreshes_targets_and_stops_at_safety_confirmation() {
    let first = save_snapshot();
    let mut second = first.clone();
    second.version += 1;
    second.elements[0].reference.snapshot = second.version;
    second.elements[0].name = "Blue Send".into();
    let mut events = FixtureUi::new(first.clone(), []);
    let mut executor = FixtureExecutor::new(first.clone(), events.event_sink());
    let outcomes = Engine {
        reader: &mut Snapshots(vec![first, second].into_iter()),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut executor,
        verifier: &mut EventVerifier,
    }
    .run_spoken_request(
        "Um, could you tap Save and then hit the blue send button and then click Save",
        &SpeechResolver::default(),
        TIMEOUT,
    );
    assert_eq!(
        outcomes,
        [
            StepOutcome::Completed(Verification::Verified),
            StepOutcome::NeedsConfirmation(Impact::Send),
        ],
    );
}

#[test]
fn spoken_compound_runs_bare_button_between_explicit_commands() {
    let snapshot = save_snapshot();
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut executor = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let outcomes = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut executor,
        verifier: &mut EventVerifier,
    }
    .run_spoken_request(
        "click Save then save then click Save",
        &SpeechResolver::default(),
        TIMEOUT,
    );
    assert_eq!(
        outcomes,
        [StepOutcome::Completed(Verification::Verified); 3]
    );
}

#[test]
fn spoken_compound_does_not_continue_after_unverified_action() {
    let snapshot = save_snapshot();
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut executor = EvidenceExecutor {
        sink: events.event_sink(),
        emitted: None,
    };
    let outcomes = Engine {
        reader: &mut Snapshots(vec![snapshot].into_iter()),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut executor,
        verifier: &mut EventVerifier,
    }
    .run_spoken_request(
        "Tap Save then click Save",
        &SpeechResolver::default(),
        TIMEOUT,
    );
    assert_eq!(outcomes, [StepOutcome::Completed(Verification::Unknown)]);
}

#[test]
fn demo_verifies_the_fixture_end_to_end() {
    let dir = TestDirectory::new("demo");
    let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
        .args(["click", "save"])
        .current_dir(&dir.0)
        .output()
        .unwrap();

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "Verified: invoked Save (simulated; no desktop changes).",
    );
    let log = fs::read_to_string(dir.0.join("zipline-audit.log")).unwrap();
    assert!(log.ends_with("snapshot=1 target=1 operation=invoke impact=Routine decision=Allow\n"));
}

#[test]
fn audited_gate_stops_sensitive_dispatch_and_appends_metadata_only() {
    let dir = TestDirectory::new("safety");
    let path = dir.0.join("audit.log");
    let gate = AuditedPolicy::open(&path).unwrap();
    let cases = [
        ("Send message", Impact::Send, "Confirm(Send)"),
        ("Delete file", Impact::Delete, "Confirm(Delete)"),
        ("Pay now", Impact::Pay, "Confirm(Pay)"),
        ("Allow access", Impact::Permissions, "Confirm(Permissions)"),
        ("Install update", Impact::Install, "Confirm(Install)"),
        ("User Account Control", Impact::AdminOrUac, "Block"),
    ];
    for (name, impact, _) in cases {
        let mut snapshot = save_snapshot();
        snapshot.elements[0].name = name.into();
        let outcome = Engine {
            reader: &mut FixtureUi::new(snapshot, []),
            events: &mut FixtureUi::default(),
            commands: &Grammar,
            safety: &gate,
            actions: &mut NeverExecute,
            verifier: &mut EventVerifier,
        }
        .run_step(&format!("click {name}"), TIMEOUT);
        assert_eq!(
            outcome,
            if impact == Impact::AdminOrUac {
                StepOutcome::Blocked
            } else {
                StepOutcome::NeedsConfirmation(impact)
            }
        );
    }
    drop(gate);

    let gate = AuditedPolicy::open(&path).unwrap();
    assert_eq!(
        gate.assess(&Proposal {
            action: Action {
                target: SAVE,
                operation: Operation::SetValue("private\ntext".into()),
            },
            impact: Impact::Unknown,
        }),
        Decision::Confirm(Impact::Unknown),
    );
    let log = fs::read_to_string(&path).unwrap();
    let mut entries = log.lines().map(|line| {
        let (time, metadata) = line.split_once(' ').unwrap();
        assert!(
            time.strip_prefix("unix_ms=")
                .unwrap()
                .parse::<u128>()
                .unwrap()
                > 0
        );
        metadata
    });
    for (_, impact, decision) in cases {
        assert_eq!(
            entries.next().unwrap(),
            format!("snapshot=1 target=1 operation=invoke impact={impact:?} decision={decision}")
        );
    }
    assert_eq!(
        entries.next(),
        Some("snapshot=1 target=1 operation=set_value impact=Unknown decision=Confirm(Unknown)")
    );
    assert_eq!(entries.next(), None);
}

#[test]
fn demo_refuses_to_run_when_audit_log_cannot_be_opened() {
    let dir = TestDirectory::new("demo-audit-blocked");
    fs::create_dir(dir.0.join("zipline-audit.log")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
        .args(["click", "save"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("Demo blocked:")
    );
}

#[cfg(windows)]
#[test]
fn voice_demo_checks_the_audit_log_before_starting_voice_input() {
    let dir = TestDirectory::new("voice-audit-blocked");
    fs::create_dir(dir.0.join("zipline-audit.log")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
        .args(["--voice", "libvosk.dll", "model"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("Demo blocked:"), "{stderr}");
}

#[cfg(windows)]
#[test]
fn sherpa_voice_setup_failure_points_to_a_working_typed_command() {
    let dir = TestDirectory::new("sherpa-typed-fallback");
    let zipline = env!("CARGO_BIN_EXE_zipline");
    let output = Command::new(zipline)
        .arg("--voice-sherpa")
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("expected a runtime DLL and a model directory"),
        "{stderr}"
    );
    assert!(stderr.contains("zipline click save"), "{stderr}");

    let typed = Command::new(zipline)
        .args(["click", "save"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(typed.status.success());
    let stdout = String::from_utf8(typed.stdout).unwrap();
    assert!(stdout.starts_with("Verified: invoked Save"), "{stdout}");
}

#[cfg(windows)]
#[test]
fn malformed_zipformer_assets_fail_before_loading_the_runtime() {
    use zipline::voice::windows::Zipformer;

    let dir = TestDirectory::new("sherpa-malformed-assets");
    let dll = dir.0.join("missing.dll");
    for part in ["encoder", "decoder", "joiner"] {
        fs::write(
            dir.0
                .join(format!("{part}-epoch-99-avg-1-chunk-16-left-64.int8.onnx")),
            [0x08, 0x07],
        )
        .unwrap();
    }
    fs::write(
        dir.0.join("tokens.txt"),
        "<blk> 0\r\n\r\n<html> download failed</html>\r\n",
    )
    .unwrap();
    let error = Zipformer::load(&dll, &dir.0).err().unwrap().to_string();
    assert!(error.contains("tokens.txt at line 3"), "{error}");
    assert!(
        error.contains("expected a symbol and an integer ID"),
        "{error}"
    );

    let encoder = dir
        .0
        .join("encoder-epoch-99-avg-1-chunk-16-left-64.int8.onnx");
    for invalid in [b"".as_slice(), b"<html>"] {
        fs::write(&encoder, invalid).unwrap();
        let error = Zipformer::load(&dll, &dir.0).err().unwrap().to_string();
        assert!(error.contains("invalid ONNX header"), "{error}");
        assert!(error.contains("encoder"), "{error}");
    }
}

#[test]
fn voice_file_requires_voice_configuration_and_rejects_text_commands() {
    let dir = TestDirectory::new("voice-file-options");
    for (args, error) in [
        (
            &["--voice-file", "clip.pcm"][..],
            "--voice-file requires --voice",
        ),
        (
            &[
                "--voice",
                "libvosk.dll",
                "model",
                "--voice-file",
                "clip.pcm",
                "click",
                "save",
            ][..],
            "cannot combine --voice with a text command",
        ),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
            .args(args)
            .current_dir(&dir.0)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(error), "{stderr}");
    }
}

#[cfg(windows)]
#[test]
fn voice_file_rejects_invalid_recordings_without_opening_the_microphone() {
    let dir = TestDirectory::new("voice-file-format");
    let audio = dir.0.join("clip.pcm");
    for (data, error) in [
        (Vec::new(), "expected up to 30 s of 16 kHz mono"),
        (vec![0], "expected up to 30 s of 16 kHz mono"),
        (b"RIFF\0\0\0\0WAVE".to_vec(), "malformed RIFF/WAV"),
        (
            vec![0; 16_000 * 2 * 30 + 2],
            "expected up to 30 s of 16 kHz mono",
        ),
    ] {
        fs::write(&audio, data).unwrap();
        for (flag, dll) in [
            ("--voice", "libvosk.dll"),
            ("--voice-sherpa", "sherpa-onnx-c-api.dll"),
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_zipline"))
                .args([flag, dll, "model", "--voice-file"])
                .arg(&audio)
                .current_dir(&dir.0)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(error), "{stderr}");
        }
        assert_eq!(fs::read(dir.0.join("zipline-audit.log")).unwrap(), b"");
    }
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
        run(snapshot, &mut events, "click save", &Grammar, &mut executor),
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
        run(snapshot, &mut events, "click save", &Grammar, &mut executor),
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
            &Grammar,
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
            &Grammar,
            &mut NeverExecute
        ),
        StepOutcome::Unmatched,
    );
    assert_eq!(
        run(
            snapshot,
            &mut FixtureUi::default(),
            "click save",
            &Grammar,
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

#[test]
fn dispatch_reassesses_routine_proposals_against_the_live_target() {
    let routine = FixedProposal(Impact::Routine);
    let mut snapshot = save_snapshot();
    let mut events = FixtureUi::default();
    assert_eq!(
        run(
            snapshot.clone(),
            &mut events,
            "",
            &routine,
            &mut NeverExecute
        ),
        StepOutcome::NeedsConfirmation(Impact::Unknown),
    );
    snapshot.elements[0].name = "Run as administrator".into();
    assert_eq!(
        run(
            snapshot.clone(),
            &mut events,
            "",
            &routine,
            &mut NeverExecute
        ),
        StepOutcome::Blocked,
    );
    snapshot.elements.push(snapshot.elements[0].clone());
    assert_eq!(
        run(snapshot, &mut events, "", &routine, &mut NeverExecute),
        StepOutcome::ActionFailed(ActionError::StaleTarget),
    );
}
