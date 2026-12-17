use howlpc::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    app::{
        adopt_zipline_files,
        cli::{RunMode, TargetSpec, parse_args},
        driver::{SplitDriver, UiDriver, default_fixture_driver, fixture_driver_from_snapshot},
        session::{
            AppSession, StdIo, StepReport, UserIo, redact_for_remote, sanitize_for_terminal,
            split_meta_args,
        },
    },
    brain::{
        ByokProvider, CredentialStore, LocalProvider, ProviderConfig,
        contract::{Brain, BrainMode, DecisionContext},
    },
    core::contract::{SkillOutcome, SkillStop},
    ocr::contract::{OcrReader, OcrUnavailable, Region, TextLine},
    overlay::contract::{Hint, HintKind, Overlay, TargetRect, WolfState},
    safety::{AuditedPolicy, FixedPolicy, contract::Impact},
    skills::FileSkills,
    uia::{
        FixtureUi,
        contract::{ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent},
    },
    verification::contract::Verification,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    env, fs, io,
    path::PathBuf,
    process::{Command, Stdio},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

static DIR_COUNTER: AtomicU64 = AtomicU64::new(1);

#[cfg(windows)]
#[test]
fn explorer_commands_are_audited_and_overwrites_require_confirmation() {
    use howlpc::app::driver::ExplorerChange;

    struct Explorer(PathBuf, Rc<RefCell<Vec<String>>>);

    impl UiDriver for Explorer {
        fn label(&self) -> &str {
            "explorer-test"
        }

        fn snapshot(&mut self) -> Snapshot {
            Snapshot {
                version: 1,
                quality: TreeQuality::Partial,
                elements: vec![],
            }
        }

        fn discard_pending(&mut self) {}

        fn next_event(&mut self, _: Duration) -> Option<UiEvent> {
            None
        }

        fn execute(&mut self, _: &Action, _: Route) -> Result<Receipt, ActionError> {
            panic!("Explorer commands must not dispatch a generic UI action");
        }

        fn explorer_folder(&mut self) -> Option<PathBuf> {
            Some(self.0.clone())
        }

        fn execute_explorer(&mut self, change: &ExplorerChange) -> Result<bool, ActionError> {
            self.1.borrow_mut().push(format!("{change:?}"));
            Ok(true)
        }
    }

    let dir = TestDir::new("explorer-dispatch");
    let audit_path = dir.0.join("audit");
    fs::create_dir(dir.0.join("Archive")).unwrap();
    fs::write(dir.0.join("Invoice.txt"), "source").unwrap();
    fs::write(dir.0.join("Duplicate.txt"), "original").unwrap();
    fs::write(dir.0.join("Archive").join("Invoice.txt"), "original").unwrap();
    let dispatched = Rc::new(RefCell::new(Vec::new()));
    let mut session = AppSession::new(
        Box::new(Explorer(dir.0.clone(), dispatched.clone())),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_millis(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [false, false, true]);
    assert_eq!(
        session.run_spoken_request(
            "please create folder Receipts then rename Invoice to Invoice 2026",
            &mut io
        ),
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(
        session.run_spoken_request("rename Invoice to Duplicate", &mut io),
        std::process::ExitCode::FAILURE
    );
    assert_eq!(
        session.run_spoken_request("move Invoice to Archive", &mut io),
        std::process::ExitCode::FAILURE
    );
    assert_eq!(dispatched.borrow().len(), 2);
    assert_eq!(
        session.run_spoken_request("move Invoice to Archive", &mut io),
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(dispatched.borrow().len(), 3);
    assert_eq!(io.confirm_prompts.len(), 3);
    assert!(
        io.confirm_prompts
            .iter()
            .all(|prompt| prompt.contains("replaces the existing file"))
    );
    let audit = fs::read_to_string(audit_path).unwrap();
    assert!(audit.contains("operation=create_folder impact=Routine decision=Allow"));
    assert!(audit.contains("operation=rename impact=Delete decision=Confirm(Delete)"));
    assert!(audit.contains("operation=move impact=Delete decision=Confirm(Delete)"));
    assert!(!audit.contains("Invoice"));
}

#[test]
fn missing_invoke_event_requires_the_expected_explorer_folder_change() {
    struct Explorer {
        before: PathBuf,
        after: PathBuf,
        dispatched: bool,
    }

    impl UiDriver for Explorer {
        fn label(&self) -> &str {
            "explorer-test"
        }

        fn snapshot(&mut self) -> Snapshot {
            Snapshot {
                version: 1,
                quality: TreeQuality::Partial,
                elements: vec![Element {
                    reference: ElementRef { snapshot: 1, id: 1 },
                    role: Role::Other,
                    name: "Inbox".into(),
                }],
            }
        }

        fn discard_pending(&mut self) {}

        fn next_event(&mut self, _: Duration) -> Option<UiEvent> {
            None
        }

        fn execute(&mut self, action: &Action, _: Route) -> Result<Receipt, ActionError> {
            self.dispatched = true;
            Ok(Receipt {
                expected: UiEvent {
                    source: action.target,
                    kind: ChangeKind::Invoked,
                },
            })
        }

        fn explorer_folder(&mut self) -> Option<PathBuf> {
            Some(
                if self.dispatched {
                    &self.after
                } else {
                    &self.before
                }
                .clone(),
            )
        }
    }

    let dir = TestDir::new("explorer-verification");
    let inbox = dir.0.join("Inbox");
    let unrelated = dir.0.join("Unrelated");
    fs::create_dir(&inbox).unwrap();
    fs::create_dir(&unrelated).unwrap();

    for (after, expected_exit, expected_text) in [
        (
            inbox,
            std::process::ExitCode::SUCCESS,
            "Verified: invoked Inbox.",
        ),
        (
            dir.0.clone(),
            std::process::ExitCode::FAILURE,
            "Could not verify: invoke 'Inbox'. Check the target before retrying.",
        ),
        (
            unrelated,
            std::process::ExitCode::FAILURE,
            "Could not verify: invoke 'Inbox'. Check the target before retrying.",
        ),
    ] {
        let mut session = AppSession::new(
            Box::new(Explorer {
                before: dir.0.clone(),
                after,
                dispatched: false,
            }),
            Box::new(FixedPolicy),
            Box::new(RecordingOverlay::default()),
            Box::new(howlpc::ocr::NoOcr),
            Box::new(howlpc::brain::DisabledBrain),
            CredentialStore::default(),
            FileSkills::open(dir.0.join("skills")).unwrap(),
            Route::BackgroundOnly,
            Duration::from_millis(1),
        );
        let mut io = ScriptedIo::new(Vec::<&str>::new(), [true]);
        assert_eq!(
            session.run_spoken_request("open Inbox", &mut io),
            expected_exit
        );
        assert!(
            io.stdout.iter().any(|line| line.starts_with(expected_text)),
            "{:?}",
            io.stdout
        );
    }
}

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let id = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("howlpc-app-{name}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ScriptedIo {
    inputs: VecDeque<String>,
    confirmations: VecDeque<bool>,
    stdout: Vec<String>,
    stderr: Vec<String>,
    confirm_prompts: Vec<String>,
}

impl ScriptedIo {
    fn new(
        inputs: impl IntoIterator<Item = impl Into<String>>,
        confirmations: impl IntoIterator<Item = bool>,
    ) -> Self {
        Self {
            inputs: inputs.into_iter().map(Into::into).collect(),
            confirmations: confirmations.into_iter().collect(),
            stdout: Vec::new(),
            stderr: Vec::new(),
            confirm_prompts: Vec::new(),
        }
    }
}

impl UserIo for ScriptedIo {
    fn confirm(&mut self, prompt: &str) -> io::Result<bool> {
        self.confirm_prompts.push(prompt.to_string());
        Ok(self.confirmations.pop_front().unwrap_or(false))
    }

    fn println(&mut self, line: &str) {
        self.stdout.push(line.to_string());
    }

    fn eprintln(&mut self, line: &str) {
        self.stderr.push(line.to_string());
    }
}

#[derive(Clone, Default)]
struct RecordingOverlay {
    hints: Rc<RefCell<Vec<(HintKind, String)>>>,
    wolves: Rc<RefCell<Vec<(WolfState, String)>>>,
    hidden: Rc<RefCell<usize>>,
}

impl Overlay for RecordingOverlay {
    fn show(&mut self, hint: Hint<'_>) {
        self.hints
            .borrow_mut()
            .push((hint.kind, hint.text.to_string()));
    }

    fn show_wolf(&mut self, wolf: WolfState, hint: Hint<'_>, _target: Option<TargetRect>) {
        self.wolves.borrow_mut().push((wolf, hint.text.to_string()));
        self.show(hint);
    }

    fn hide(&mut self) {
        *self.hidden.borrow_mut() += 1;
    }
}

struct StubOcr {
    lines: Vec<TextLine>,
}

impl OcrReader for StubOcr {
    fn read_region(&mut self, _changed: Region) -> Result<Vec<TextLine>, OcrUnavailable> {
        Ok(self.lines.clone())
    }
}

struct RecordingRemoteBrain {
    seen_commands: Rc<RefCell<Vec<String>>>,
    seen_elements: Rc<RefCell<Vec<Vec<String>>>>,
    suggestion: Option<Action>,
}

impl Brain for RecordingRemoteBrain {
    fn mode(&self) -> BrainMode {
        BrainMode::RemoteOptIn
    }

    fn suggest(&mut self, context: DecisionContext<'_>) -> Option<Action> {
        self.seen_commands
            .borrow_mut()
            .push(context.command.to_string());
        self.seen_elements.borrow_mut().push(
            context
                .changed_elements
                .iter()
                .map(|element| element.name.clone())
                .collect(),
        );
        self.suggestion.clone()
    }
}

fn form_snapshot() -> Snapshot {
    Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: vec![
            Element {
                reference: ElementRef { snapshot: 1, id: 1 },
                role: Role::Edit,
                name: "Name".into(),
            },
            Element {
                reference: ElementRef { snapshot: 1, id: 2 },
                role: Role::Checkbox,
                name: "Agree".into(),
            },
            Element {
                reference: ElementRef { snapshot: 1, id: 3 },
                role: Role::Button,
                name: "Save".into(),
            },
            Element {
                reference: ElementRef { snapshot: 1, id: 4 },
                role: Role::Button,
                name: "Send".into(),
            },
            Element {
                reference: ElementRef { snapshot: 1, id: 5 },
                role: Role::Button,
                name: "Run as administrator".into(),
            },
        ],
    }
}

struct ObservedExecutor(FixtureExecutor, Rc<RefCell<Vec<Action>>>);

impl ActionExecutor for ObservedExecutor {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.1.borrow_mut().push(action.clone());
        self.0.execute(action, route)
    }
}

#[test]
fn live_actions_require_confirmation_regardless_of_spoken_wording_or_operation() {
    let cases = [
        (
            "Shoot it over",
            Role::Button,
            "please hit shoot it over",
            Impact::Send,
        ),
        (
            "Get rid of it",
            Role::Button,
            "PRESS get rid of it",
            Impact::Delete,
        ),
        ("Buy", Role::Button, "choose buy", Impact::Pay),
        ("Set it up", Role::Button, "tap set it up", Impact::Unknown),
        ("Continue", Role::Button, "continue", Impact::Install),
        ("Ｓｅｎｄ", Role::Button, "click Ｓｅｎｄ", Impact::Unknown),
        ("Send", Role::Edit, "type draft into send", Impact::Send),
        ("Pay", Role::Checkbox, "toggle pay", Impact::Pay),
        (
            "Install",
            Role::Other,
            "scroll down in install",
            Impact::Install,
        ),
        ("Done", Role::Other, "select done", Impact::Install),
    ];
    let snapshot = Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: cases
            .iter()
            .enumerate()
            .map(|(index, (name, role, _, _))| Element {
                reference: ElementRef {
                    snapshot: 1,
                    id: index as u64 + 1,
                },
                role: *role,
                name: (*name).into(),
            })
            .collect(),
    };
    let dir = TestDir::new("live-actions");
    let skills_path = dir.0.join("skills.txt");
    fs::write(&skills_path, "howlpc-skills 1\nskill\tsequence\nact\tbutton\tContinue\tinvoke\nact\tbutton\tSet it up\tinvoke\n").unwrap();
    let executed = Rc::new(RefCell::new(Vec::new()));
    let events = FixtureUi::default();
    let executor = ObservedExecutor(
        FixtureExecutor::new(snapshot.clone(), events.event_sink()),
        executed.clone(),
    );
    let mut session = AppSession::new(
        Box::new(SplitDriver::new(
            "live-like",
            FixtureUi::new(snapshot, []),
            events,
            executor,
        )),
        Box::new(FixedPolicy),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(&skills_path).unwrap(),
        Route::BackgroundOnly,
        Duration::from_millis(100),
    );
    for (name, _, transcript, impact) in cases {
        let mut io = ScriptedIo::new(Vec::<&str>::new(), [false]);
        assert_eq!(
            session.run_command(transcript, &mut io),
            StepReport::NeedsConfirmation(impact),
            "{transcript}"
        );
        assert_eq!(io.confirm_prompts.len(), 1);
        assert!(io.confirm_prompts[0].contains(name));
    }
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [false]);
    assert_eq!(
        session.run_command("append \" for Thursday\" to Send", &mut io),
        StepReport::NeedsConfirmation(Impact::Send)
    );
    assert!(io.confirm_prompts[0].contains("append to 'Send' with \" for Thursday\""));

    for transcript in ["shoot it over", "buy then install", "click scent"] {
        let mut io = ScriptedIo::new(Vec::<&str>::new(), [true]);
        assert!(matches!(
            session.run_command(transcript, &mut io),
            StepReport::Unmatched { .. }
        ));
        assert!(io.confirm_prompts.is_empty());
    }
    assert!(executed.borrow().is_empty());

    let mut io = ScriptedIo::new(Vec::<&str>::new(), [true, false]);
    assert_eq!(
        session.run_skill("sequence", &[], &mut io).unwrap(),
        SkillOutcome::Stopped {
            step: 1,
            reason: SkillStop::NeedsConfirmation(Impact::Unknown),
        }
    );
    assert_eq!(io.confirm_prompts.len(), 2);
    assert!(io.confirm_prompts[0].contains("Continue"));
    assert!(io.confirm_prompts[1].contains("Set it up"));
    assert_eq!(executed.borrow().len(), 1);
    assert_eq!(executed.borrow()[0].target.id, 5);

    executed.borrow_mut().clear();
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [true, false]);
    assert_eq!(
        session.run_spoken_request(
            "Um, can you tap Continue then tap Set it up then tap Buy",
            &mut io
        ),
        std::process::ExitCode::FAILURE
    );
    assert_eq!(io.confirm_prompts.len(), 2);
    assert!(io.confirm_prompts[1].contains("Set it up"));
    assert_eq!(executed.borrow().len(), 1);
    assert_eq!(executed.borrow()[0].target.id, 5);
}

#[test]
fn provider_operations_use_the_resolved_label_and_reject_stale_targets() {
    let dir = TestDir::new("provider-actions");
    let mut snapshot = form_snapshot();
    snapshot.elements[0].name = "Send".into();
    snapshot.elements[2].name = "Continue\u{202e}".into();
    let mut session = AppSession::new(
        fixture_driver_from_snapshot(snapshot),
        Box::new(FixedPolicy),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_millis(100),
    );
    for (target, operation, expected, label) in [
        (
            ElementRef { snapshot: 1, id: 1 },
            Operation::SetValue("draft \"body\"\u{202e}\n".into()),
            StepReport::NeedsConfirmation(Impact::Send),
            Some(r#"set value in 'Send' to "draft \"body\"\u{202e}\n""#),
        ),
        (
            ElementRef { snapshot: 1, id: 1 },
            Operation::SetValue(format!("{:80}not displayed", "draft")),
            StepReport::NeedsConfirmation(Impact::Send),
            Some("\" [truncated]. Proceed?"),
        ),
        (
            ElementRef { snapshot: 1, id: 3 },
            Operation::Invoke,
            StepReport::NeedsConfirmation(Impact::Send),
            Some("invoke 'Continue\\u{202e}'"),
        ),
        (
            ElementRef { snapshot: 0, id: 1 },
            Operation::Invoke,
            StepReport::ActionFailed(ActionError::StaleTarget),
            None,
        ),
    ] {
        session.set_brain(Box::new(RecordingRemoteBrain {
            seen_commands: Rc::new(RefCell::new(Vec::new())),
            seen_elements: Rc::new(RefCell::new(Vec::new())),
            suggestion: Some(Action { target, operation }),
        }));
        let mut io = ScriptedIo::new(Vec::<&str>::new(), [false]);
        assert_eq!(
            session.run_command("please process this", &mut io),
            expected
        );
        if let Some(label) = label {
            assert_eq!(io.confirm_prompts.len(), 1);
            assert!(io.confirm_prompts[0].contains(label));
            assert!(!io.confirm_prompts[0].contains("not displayed"));
        } else {
            assert!(io.confirm_prompts.is_empty());
        }
    }
}

#[test]
fn piped_yes_is_not_approval() {
    use std::io::{BufRead, Write};

    const CHILD: &str = "HOWLPC_TEST_PIPED_APPROVAL";
    if std::env::var_os(CHILD).is_some() {
        assert_eq!(io::stdin().lock().fill_buf().unwrap(), b"yes\n");
        assert!(!StdIo.confirm("Safety confirmation required").unwrap());
        return;
    }
    let dir = TestDir::new("piped-confirmation");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "piped_yes_is_not_approval"])
        .env(CHILD, "1")
        .current_dir(&dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "yes").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
fn spoken_demo_verifies_the_fixture_end_to_end() {
    let dir = TestDir::new("spoken-demo");
    let audit = dir.0.join("howlpc-audit.log");
    let mut session = AppSession::new(
        default_fixture_driver(),
        Box::new(AuditedPolicy::open(&audit).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), []);
    assert_eq!(
        session.run_spoken_request("click save", &mut io),
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(
        io.stdout,
        ["Verified: invoked Save (simulated; no desktop changes)."]
    );
    let log = fs::read_to_string(audit).unwrap();
    assert!(log.ends_with("snapshot=1 target=1 operation=invoke impact=Routine decision=Allow\n"));
}

#[test]
fn cli_parses_targets_modes_and_optional_brain_specs() {
    let default = parse_args(Vec::<&str>::new()).unwrap();
    assert_eq!(default.target, TargetSpec::Fixture);
    assert_eq!(default.mode, RunMode::Help);
    assert!(matches!(default.brain, ProviderConfig::Disabled));
    assert!(!default.overlay);

    let chrome = parse_args([
        "--target",
        "chrome",
        "--url",
        "http://127.0.0.1:8080",
        "--allow-foreground",
        "--voice",
        "vosk.dll",
        "model",
    ])
    .unwrap();
    assert_eq!(
        chrome.target,
        TargetSpec::Chrome {
            url: Some("http://127.0.0.1:8080".into()),
            headless: false,
            profile_dir: None,
        }
    );
    assert!(matches!(chrome.mode, RunMode::Voice { .. }));
    assert!(chrome.overlay);
    assert!(chrome.allow_foreground);

    let ocr = parse_args(["ocr", "10", "20", "300", "120"]).unwrap();
    assert_eq!(
        ocr.mode,
        RunMode::Ocr {
            x: 10,
            y: 20,
            width: 300,
            height: 120
        }
    );

    let local = parse_args(["--brain", "local:ollama:qwen2.5:3b"]).unwrap();
    assert!(matches!(
        local.brain,
        ProviderConfig::Local {
            provider: LocalProvider::Ollama,
            ..
        }
    ));

    let byok = parse_args(["--brain", "byok:openai:gpt-4o-mini"]).unwrap();
    assert!(matches!(
        byok.brain,
        ProviderConfig::Byok {
            provider: ByokProvider::OpenAi,
            ..
        }
    ));

    assert!(parse_args(["--target", "chrome", "--cdp", "http://127.0.0.1:9222"]).is_err());
    assert!(parse_args(["--brain-addr", "127.0.0.1:11434"]).is_err());
    assert!(parse_args(["--unknown-flag"]).is_err());
}

#[test]
fn inspect_bounds_a_noisy_snapshot_and_navigation_clears_the_hint() {
    let dir = TestDir::new("inspect");
    let mut snapshot = form_snapshot();
    snapshot.elements = (0..=65)
        .map(|id| Element {
            reference: ElementRef {
                snapshot: snapshot.version,
                id,
            },
            role: Role::Other,
            name: format!("Control {id}"),
        })
        .collect();
    for (id, role, name) in [
        (66, Role::Other, "Control 0"),
        (67, Role::Button, "Control 0"),
        (68, Role::Other, " \t"),
        (69, Role::Other, ""),
    ] {
        snapshot.elements.insert(
            1,
            Element {
                reference: ElementRef {
                    snapshot: snapshot.version,
                    id,
                },
                role,
                name: name.into(),
            },
        );
    }
    let overlay = RecordingOverlay::default();
    let hidden = overlay.hidden.clone();
    let mut session = AppSession::new(
        fixture_driver_from_snapshot(snapshot),
        Box::new(AuditedPolicy::open(dir.0.join("audit.log")).unwrap()),
        Box::new(overlay),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::ZERO,
    );
    let mut io = ScriptedIo::new(
        [
            "click missing",
            ":inspect",
            ":url https://example.test",
            ":quit",
        ],
        [],
    );
    assert_eq!(
        session.run_script(std::mem::take(&mut io.inputs), &mut io),
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(*hidden.borrow(), 2);
    assert!(
        io.stderr
            .iter()
            .any(|line| line.starts_with("Navigation failed:"))
    );
    assert!(
        io.stdout
            .iter()
            .any(|line| line == "  1. [other] \"Control 0\" (2 matches)")
    );
    assert!(
        io.stdout
            .iter()
            .any(|line| line == "  2. [button] \"Control 0\"")
    );
    assert!(io.stdout.iter().any(|line| line
        == "Showing 60 of 67 unique named entries (68 named elements, 2 blank names filtered)."));
    assert!(!io.stdout.iter().any(|line| line.contains("Control 65")));
}

#[test]
fn voice_file_requires_runtime_and_excludes_typed_commands() {
    assert!(matches!(
        parse_args(["--voice", "runtime.dll", "model", "--voice-file", "voice.wav"])
            .unwrap().mode,
        RunMode::Voice { file: Some(path), .. } if path == std::path::Path::new("voice.wav")
    ));
    for args in [
        vec!["--voice-file", "voice.wav"],
        vec!["--voice", "libvosk.dll", "model", "--voice-file"],
        vec!["--voice-file", "--voice", "runtime.dll", "model"],
        vec![
            "--voice",
            "libvosk.dll",
            "model",
            "--voice-file",
            "voice.wav",
            "--voice-file",
            "second.wav",
        ],
        vec![
            "--voice",
            "libvosk.dll",
            "model",
            "--voice-file",
            "voice.wav",
            "click save",
        ],
    ] {
        assert!(parse_args(args).is_err());
    }
}

#[test]
fn byok_key_cli_accepts_only_a_provider_and_an_environment_variable_for_setup() {
    assert_eq!(
        parse_args(["byok-key", "set", "openai", "HOWLPC_TEST_KEY"])
            .unwrap()
            .mode,
        RunMode::ByokKey {
            provider: ByokProvider::OpenAi,
            from_env: Some("HOWLPC_TEST_KEY".into()),
        }
    );
    assert_eq!(
        parse_args(["byok-key", "remove", "gemini"]).unwrap().mode,
        RunMode::ByokKey {
            provider: ByokProvider::Gemini,
            from_env: None,
        }
    );
    assert!(parse_args(["byok-key", "set", "openai"]).is_err());
    assert!(parse_args(["byok-key", "remove", "openai", "extra"]).is_err());
}

#[cfg(windows)]
#[test]
fn byok_key_cli_requires_a_valid_environment_value_without_echoing_it() {
    let dir = TestDir::new("byok-setup");
    let cli = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_howl"));
        cmd.args(["byok-key", "set", "openai", "HOWLPC_TEST_KEY"])
            .current_dir(&dir.0);
        cmd
    };
    let missing = cli().env_remove("HOWLPC_TEST_KEY").output().unwrap();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Could not read the BYOK key"));

    let invalid_key = "dummy value with internal spaces";
    let invalid = cli().env("HOWLPC_TEST_KEY", invalid_key).output().unwrap();
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&invalid.stderr);
    assert!(stderr.contains("InvalidConfig"));
    assert!(!stderr.contains(invalid_key));
    assert!(!dir.0.join("howlpc-audit.log").exists());
}

#[test]
fn repl_records_replays_skills_enforces_safety_and_drives_overlay_and_ocr() {
    let dir = TestDir::new("repl");
    let audit_path = dir.0.join("audit.log");
    let skills_path = dir.0.join("skills.txt");

    let overlay = RecordingOverlay::default();
    let overlay_hints = overlay.hints.clone();
    let overlay_wolves = overlay.wolves.clone();
    let overlay_hidden = overlay.hidden.clone();

    let ocr = StubOcr {
        lines: vec![TextLine {
            region: Region {
                x: 12,
                y: 24,
                width: 120,
                height: 22,
            },
            text: "Hello from OCR".into(),
        }],
    };

    let mut session = AppSession::new(
        fixture_driver_from_snapshot(form_snapshot()),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(overlay),
        Box::new(ocr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(&skills_path).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );

    let mut io = ScriptedIo::new(
        [
            ":inspect",
            ":ocr 10 20 200 100",
            ":record start fill_form user=Alex",
            "type Alex into Name",
            "toggle Agree",
            "click Save",
            ":record finish",
            ":skills",
            ":skill run fill_form user=Jordan",
            "click Send",                 // declined
            "click Send",                 // approved
            "click Run as administrator", // hard-blocked, never confirmable
            ":quit",
        ],
        [false, true, true],
    );

    let code = session.run_script(std::mem::take(&mut io.inputs), &mut io);
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert!(*overlay_hidden.borrow() >= 1);

    let joined_out = io.stdout.join("\n");
    assert!(
        joined_out.contains("Hello from OCR"),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Saved skill 'fill_form' (3 step(s))"),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Saved skills: fill_form"),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Skill 'fill_form' completed."),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Stopped: confirmation required (Send) and not approved."),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Verified: invoked Send"),
        "stdout:\n{joined_out}"
    );
    assert!(
        joined_out.contains("Blocked: action vetoed by safety policy."),
        "stdout:\n{joined_out}"
    );

    // AdminOrUac must never trigger a confirmation prompt (only the two Send attempts prompted).
    assert_eq!(io.confirm_prompts.len(), 2);

    // Overlay saw progress, confirmation required, and result hints.
    let hints = overlay_hints.borrow();
    assert!(hints.iter().any(|(kind, _)| *kind == HintKind::Progress));
    assert!(
        hints
            .iter()
            .any(|(kind, _)| *kind == HintKind::ConfirmationRequired)
    );
    assert!(hints.iter().any(|(kind, _)| *kind == HintKind::Result));

    // Each result shows the wolf for what really happened, in order.
    let recorded = overlay_wolves.borrow();
    let wolves: Vec<(WolfState, &str)> = recorded
        .iter()
        .map(|(wolf, text)| (*wolf, text.as_str()))
        .skip_while(|(_, text)| *text != "Skill 'fill_form' completed.")
        .collect();
    assert_eq!(
        wolves,
        [
            (WolfState::Done, "Skill 'fill_form' completed."),
            (WolfState::NotConfirmed, "Action cancelled."),
            (WolfState::Done, "Verified: invoke 'Send'"),
            (
                WolfState::Stopped,
                "Blocked by safety policy: 'Run as administrator'"
            ),
        ]
    );

    // Skill persisted on disk and audit log recorded metadata only.
    let skills_text = fs::read_to_string(&skills_path).unwrap();
    assert!(skills_text.contains("skill\tfill_form"));
    assert!(skills_text.contains("param\tedit\tName\tuser"));

    let audit = fs::read_to_string(&audit_path).unwrap();
    assert!(audit.contains("impact=AdminOrUac decision=Block"));
    assert!(!audit.contains("Alex"));
    assert!(!audit.contains("Jordan"));
    assert!(!audit.contains("Run as administrator"));
}

#[test]
fn spoken_request_uses_app_safety_and_stops_before_later_clauses() {
    let dir = TestDir::new("spoken-request");
    let audit_path = dir.0.join("audit.log");
    let mut session = AppSession::new(
        fixture_driver_from_snapshot(form_snapshot()),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [false]);

    let code = session.run_spoken_request(
        "Um, can you tap Save then hit Send then save please",
        &mut io,
    );

    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert_eq!(
        io.stdout,
        [
            "Verified: invoked Save (simulated; no desktop changes).",
            "Stopped: confirmation required (Send) and not approved.",
        ]
    );
    assert_eq!(io.confirm_prompts.len(), 1);
    let audit = fs::read_to_string(audit_path).unwrap();
    assert_eq!(audit.lines().count(), 2, "{audit}");
    assert!(
        audit.contains("operation=invoke impact=Send decision=Confirm(Send)"),
        "{audit}"
    );
}

#[test]
fn remote_brain_fallback_redacts_inputs_and_still_applies_safety_and_verification() {
    let dir = TestDir::new("brain-fallback");
    let audit_path = dir.0.join("audit.log");
    let skills_path = dir.0.join("skills.txt");

    let seen_commands = Rc::new(RefCell::new(Vec::new()));
    let seen_elements = Rc::new(RefCell::new(Vec::new()));
    let brain = RecordingRemoteBrain {
        seen_commands: seen_commands.clone(),
        seen_elements: seen_elements.clone(),
        suggestion: Some(Action {
            target: ElementRef { snapshot: 1, id: 4 }, // "Send" button -> Impact::Send!
            operation: Operation::Invoke,
        }),
    };

    let mut snapshot = form_snapshot();
    snapshot.elements[0].name = "Email alex@example.com".into();

    let mut session = AppSession::new(
        fixture_driver_from_snapshot(snapshot),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(brain),
        CredentialStore::default(),
        FileSkills::open(&skills_path).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );

    // Unmatched phrasing triggers brain fallback, but Send still requires confirmation.
    let mut declined = ScriptedIo::new(Vec::<&str>::new(), [false]);
    let report = session.run_command(
        "please dispatch message to alex@example.com with sk-secret12345",
        &mut declined,
    );
    assert_eq!(report, StepReport::NeedsConfirmation(Impact::Send));

    // Verify redaction happened before reaching the remote brain.
    {
        let commands = seen_commands.borrow();
        assert_eq!(commands.len(), 1);
        assert!(!commands[0].contains("alex@example.com"));
        assert!(!commands[0].contains("sk-secret12345"));
        assert!(commands[0].contains("[REDACTED_EMAIL]"));
        assert!(commands[0].contains("[REDACTED_KEY]"));

        let elements = seen_elements.borrow();
        assert!(elements[0][0].contains("[REDACTED_EMAIL]"));
    }

    // Approving confirmation lets the brain-suggested action execute and verify.
    let mut approved = ScriptedIo::new(Vec::<&str>::new(), [true]);
    let report = session.run_command("please dispatch message now", &mut approved);
    assert_eq!(
        report,
        StepReport::Completed {
            verification: Verification::Verified,
            target_name: "Send".into(),
            operation: Operation::Invoke,
            simulated: true,
            recorded: false,
            used_brain: true,
        }
    );
}

#[test]
fn run_skill_replays_saved_skill_directly() {
    let dir = TestDir::new("skill-direct");
    let audit_path = dir.0.join("audit.log");
    let skills_path = dir.0.join("skills.txt");
    fs::write(
        &skills_path,
        "howlpc-skills 1\nskill\tquick_save\nact\tbutton\tSave\tinvoke\n",
    )
    .unwrap();

    let mut session = AppSession::new(
        fixture_driver_from_snapshot(form_snapshot()),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(&skills_path).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), []);
    assert_eq!(
        session.run_skill("quick_save", &[], &mut io).unwrap(),
        SkillOutcome::Completed
    );
    assert_eq!(
        session.run_spoken_request("Run skill quick save", &mut io),
        std::process::ExitCode::SUCCESS
    );
    assert_eq!(io.stdout, ["Skill 'quick_save' completed."]);
}

#[test]
fn spoken_skill_replay_passes_parameters_and_does_not_guess() {
    let dir = TestDir::new("spoken-skill");
    let audit = dir.0.join("audit.log");
    let skills = dir.0.join("skills.txt");
    fs::write(
        &skills,
        "howlpc-skills 1\nskill\tfill_form\nappend-param\tedit\tName\tfirst_name\n\
         skill\tquick_save\nact\tbutton\tSave\tinvoke\n\
         skill\tquick-save\nact\tbutton\tSave\tinvoke\n\
         skill\tsave\nact\tbutton\tSend\tinvoke\n\
         skill\tsave_with_timestamp\nact\tbutton\tSave\tinvoke\n\
         skill\tsave_with_details\nappend-param\tedit\tName\tnote_as_written\nappend-param\tedit\tName\tnote_with_context\n\
         skill\tfill_form_with_first_name_as_ambiguous\nact\tbutton\tSave\tinvoke\n\
         skill\tfill_form_with_first_name_as_jordan\nappend-param\tedit\tName\textra\n\
         skill\toverlap\nappend-param\tedit\tName\tnote\nappend-param\tedit\tName\tnote_as_written\n",
    )
    .unwrap();
    let snapshot = form_snapshot();
    let events = FixtureUi::new(snapshot.clone(), []);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let executor = ObservedExecutor(
        FixtureExecutor::new(snapshot.clone(), events.event_sink()),
        actions.clone(),
    );
    let driver =
        SplitDriver::new("fixture", FixtureUi::new(snapshot, []), events, executor).simulated();
    let mut session = AppSession::new(
        Box::new(driver),
        Box::new(AuditedPolicy::open(&audit).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(&skills).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    enum Expected<'a> {
        Replay(&'a str, Vec<Operation>),
        NoReplay(&'a str),
    }
    use Expected::{NoReplay, Replay};
    let append = |text: &str| Operation::Append(text.into());
    let cases = [
        ("quick save", NoReplay("Can you rephrase")),
        ("fill form", NoReplay("No matching skill.")),
        (
            "fill form with first name as Alex Smith",
            Replay("fill_form", vec![append("Alex Smith")]),
        ),
        (
            "save with timestamp",
            Replay("save_with_timestamp", vec![Operation::Invoke]),
        ),
        (
            "save with details with note as written as Alex Smith with note with context as Casey",
            Replay(
                "save_with_details",
                vec![append("Alex Smith"), append("Casey")],
            ),
        ),
        (
            "fill form with first name as ambiguous",
            NoReplay("Can you rephrase"),
        ),
        (
            "fill form with first name as jordan",
            Replay("fill_form", vec![append("jordan")]),
        ),
        (
            "overlap with note as written as with note as written as Casey",
            Replay("overlap", vec![append("written as"), append("Casey")]),
        ),
        (
            "overlap with note as written as Alex with note as written as Casey",
            NoReplay("Can you rephrase"),
        ),
        (
            "fill form with first name as Alex with first name as Casey",
            Replay("fill_form", vec![append("Alex with first name as Casey")]),
        ),
    ];
    for (request, expected) in cases {
        let mut io = ScriptedIo::new(Vec::<&str>::new(), []);
        actions.borrow_mut().clear();
        let exit = session.run_spoken_request(&format!("Run skill {request}"), &mut io);
        match expected {
            Replay(skill, operations) => {
                assert_eq!(exit, std::process::ExitCode::SUCCESS, "{request}");
                assert_eq!(
                    io.stdout,
                    [format!("Skill '{skill}' completed.")],
                    "{request}"
                );
                assert_eq!(
                    actions
                        .borrow()
                        .iter()
                        .map(|action| &action.operation)
                        .collect::<Vec<_>>(),
                    operations.iter().collect::<Vec<_>>(),
                    "{request}"
                );
            }
            NoReplay(message) => {
                assert!(
                    io.stderr.iter().any(|line| line.contains(message)),
                    "{request}: {:?}",
                    io.stderr
                );
                assert!(actions.borrow().is_empty(), "{request}");
            }
        }
    }
}

#[test]
fn redactor_masks_emails_keys_and_long_numbers() {
    let redacted = redact_for_remote(
        "Contact user@domain.com card 4111222233334444 key=sk-abc999 token:ghp_xyz123",
    );
    assert_eq!(
        redacted,
        "Contact [REDACTED_EMAIL] card [REDACTED_NUMBER] key=[REDACTED_KEY] token:[REDACTED_KEY]"
    );
}

#[test]
fn review_regressions_cover_negative_ocr_quotes_sanitization_overwrite_and_params() {
    // Negative OCR coordinates on multi-monitor Windows setups.
    let neg_ocr = parse_args(["ocr", "-1920", "-50", "800", "200"]).unwrap();
    assert_eq!(
        neg_ocr.mode,
        RunMode::Ocr {
            x: -1920,
            y: -50,
            width: 800,
            height: 200,
        }
    );

    // Quoted arguments with spaces in meta commands.
    let args =
        split_meta_args(r#":skill run fill_form name="Alex Morgan" path='C:\My Shots\a.png'"#)
            .unwrap();
    assert_eq!(
        args,
        vec![
            ":skill",
            "run",
            "fill_form",
            "name=Alex Morgan",
            r"path=C:\My Shots\a.png"
        ]
    );
    assert!(split_meta_args(r#":screenshot "unterminated"#).is_err());
    let apostrophe_args =
        split_meta_args(r#":skill run fill_form name=O'Neill band=Rock'n'Roll ./"My Shots"/a.png"#)
            .unwrap();
    assert_eq!(
        apostrophe_args,
        vec![
            ":skill",
            "run",
            "fill_form",
            "name=O'Neill",
            "band=Rock'n'Roll",
            "./My Shots/a.png",
        ]
    );

    // Terminal control escape sanitization for untrusted UI labels.
    let safe = sanitize_for_terminal("Save\x1b[31m\r\nFake");
    assert!(!safe.contains('\x1b'));
    assert!(!safe.contains('\r'));
    assert!(!safe.contains('\n'));

    // Missing skill parameter on a later step stops BEFORE executing earlier steps.
    let dir = TestDir::new("review-regressions");
    let audit_path = dir.0.join("audit.log");
    let skills_path = dir.0.join("skills.txt");
    fs::write(
        &skills_path,
        "howlpc-skills 1\nskill\ttwo_step\nact\tbutton\tSave\tinvoke\nparam\tedit\tName\tuser\n",
    )
    .unwrap();

    let mut session = AppSession::new(
        fixture_driver_from_snapshot(form_snapshot()),
        Box::new(AuditedPolicy::open(&audit_path).unwrap()),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(&skills_path).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), []);
    assert_eq!(
        session.run_skill("two_step", &[], &mut io).unwrap(),
        SkillOutcome::Stopped {
            step: 1,
            reason: SkillStop::Unresolved
        }
    );
    // Step 0 ("Save") must NOT have executed or logged an audit entry.
    assert!(fs::read_to_string(&audit_path).unwrap().is_empty());

    // Overwriting an existing skill requires confirmation; declining preserves original.
    let mut overwrite_io = ScriptedIo::new(
        [
            ":record start two_step",
            "toggle Agree",
            ":record finish",
            ":quit",
        ],
        [false],
    );
    assert_eq!(
        session.run_script(std::mem::take(&mut overwrite_io.inputs), &mut overwrite_io),
        std::process::ExitCode::SUCCESS
    );
    let saved = fs::read_to_string(&skills_path).unwrap();
    assert!(saved.contains("act\tbutton\tSave\tinvoke"));
    assert!(!saved.contains("toggle"));

    // Brain-suggested routine actions still require confirmation (never auto-executed).
    let brain = RecordingRemoteBrain {
        seen_commands: Rc::new(RefCell::new(Vec::new())),
        seen_elements: Rc::new(RefCell::new(Vec::new())),
        suggestion: Some(Action {
            target: ElementRef { snapshot: 1, id: 3 }, // "Save" (Routine)
            operation: Operation::Invoke,
        }),
    };
    session.set_brain(Box::new(brain));
    let mut decline_brain = ScriptedIo::new(Vec::<&str>::new(), [false]);
    assert_eq!(
        session.run_command("unmatched phrasing", &mut decline_brain),
        StepReport::NeedsConfirmation(Impact::Unknown)
    );
}

#[test]
fn unverified_action_tells_the_user_to_check_before_retrying() {
    let dir = TestDir::new("unverified");
    let overlay = RecordingOverlay::default();
    let hints = overlay.hints.clone();
    let wolves = overlay.wolves.clone();
    let mut session = AppSession::new(
        fixture_driver_from_snapshot(form_snapshot()),
        Box::new(AuditedPolicy::open(dir.0.join("audit.log")).unwrap()),
        Box::new(overlay),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::ZERO,
    );
    let mut io = ScriptedIo::new(["click Save", ":quit"], []);

    assert_eq!(
        session.run_spoken_request("click Save", &mut io),
        std::process::ExitCode::SUCCESS
    );

    let result = "Could not verify: invoke 'Save'";
    assert!(
        io.stdout
            .contains(&format!("{result}. Check the target before retrying."))
    );
    assert!(hints.borrow().contains(&(HintKind::Result, result.into())));
    assert_eq!(*wolves.borrow(), [(WolfState::Idle, result.into())]);
}

#[test]
fn the_cli_renames_zipline_default_files_but_not_chosen_paths() {
    let dir = TestDir::new("zipline-files");
    fs::write(dir.0.join("zipline-skills.txt"), "zipline-skills 1\n").unwrap();
    fs::write(dir.0.join("zipline-audit.log"), "old audit\n").unwrap();
    let chosen = parse_args([
        "--skills",
        "mine.txt",
        "--audit-log",
        "mine.log",
        "--voice",
        "dll",
        "model",
    ])
    .unwrap();
    assert!(adopt_zipline_files(&dir.0, &chosen).is_empty());
    assert!(dir.0.join("zipline-skills.txt").exists() && dir.0.join("zipline-audit.log").exists());

    let defaults = parse_args(["--voice", "dll", "model"]).unwrap();
    assert!(adopt_zipline_files(&dir.0, &defaults).is_empty());
    assert_eq!(
        fs::read_to_string(dir.0.join("howlpc-skills.txt")).unwrap(),
        "zipline-skills 1\n"
    );
    assert_eq!(
        fs::read_to_string(dir.0.join("howlpc-audit.log")).unwrap(),
        "old audit\n"
    );
    assert!(
        !dir.0.join("zipline-skills.txt").exists() && !dir.0.join("zipline-audit.log").exists()
    );

    fs::write(dir.0.join("zipline-skills.txt"), "older").unwrap();
    assert!(adopt_zipline_files(&dir.0, &defaults).is_empty());
    assert_eq!(
        fs::read_to_string(dir.0.join("howlpc-skills.txt")).unwrap(),
        "zipline-skills 1\n"
    );
}

#[test]
fn binary_cli_shows_voice_help_and_rejects_text_commands() {
    let dir = TestDir::new("cli-bin");

    let help = Command::new(env!("CARGO_BIN_EXE_howl"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8(help.stdout).unwrap();
    assert!(help_out.contains("Howl"));
    assert!(help_out.contains("--target"));
    assert!(help_out.contains("--brain"));

    let default = Command::new(env!("CARGO_BIN_EXE_howl"))
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(default.status.success());
    assert_eq!(String::from_utf8(default.stdout).unwrap(), help_out);
    assert!(help_out.contains("--voice-file"));
    assert!(!help_out.contains("interactive command prompt"));

    let typed = Command::new(env!("CARGO_BIN_EXE_howl"))
        .args(["click", "save"])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(!typed.status.success());
    assert!(String::from_utf8_lossy(&typed.stderr).contains("--voice-file"));
    assert!(!dir.0.join("howlpc-audit.log").exists());
}

#[cfg(windows)]
#[test]
fn binary_cli_voice_reports_invalid_desktop_target() {
    let dir = TestDir::new("cli-desktop");
    // Desktop target attaches via NativeUi on Windows and reports a clear error for an invalid PID.
    let desktop = Command::new(env!("CARGO_BIN_EXE_howl"))
        .args([
            "--target", "desktop", "--pid", "0", "--voice", "vosk.dll", "model",
        ])
        .current_dir(&dir.0)
        .output()
        .unwrap();
    assert!(!desktop.status.success());
    let stderr = String::from_utf8(desktop.stderr).unwrap();
    assert!(
        stderr.contains("Windows UIA"),
        "expected Windows UIA error in stderr:\n{stderr}"
    );
}

/// A CLI target whose "Clean up" button opens a standard delete-confirmation dialog.
struct CleanUpDriver {
    in_dialog: bool,
    opening: bool,
    pending: VecDeque<UiEvent>,
    calls: Rc<RefCell<Vec<String>>>,
}

impl UiDriver for CleanUpDriver {
    fn label(&self) -> &str {
        "clean-up"
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn snapshot(&mut self) -> Snapshot {
        let (version, items): (u64, &[(Role, &str)]) = if self.in_dialog {
            (
                2,
                &[
                    (Role::Other, "These 3 files will be permanently deleted."),
                    (Role::Button, "OK"),
                    (Role::Button, "Cancel"),
                ],
            )
        } else {
            (1, &[(Role::Button, "Clean up"), (Role::Button, "Save")])
        };
        Snapshot {
            version,
            quality: TreeQuality::Usable,
            elements: items
                .iter()
                .zip(1..)
                .map(|(&(role, name), id)| Element {
                    reference: ElementRef {
                        snapshot: version,
                        id,
                    },
                    role,
                    name: name.into(),
                })
                .collect(),
        }
    }

    fn discard_pending(&mut self) {
        self.pending.clear();
    }

    fn next_event(&mut self, _: Duration) -> Option<UiEvent> {
        self.pending.pop_front()
    }

    fn execute(&mut self, action: &Action, _: Route) -> Result<Receipt, ActionError> {
        let current = self.snapshot();
        let element = current
            .elements
            .iter()
            .find(|element| element.reference == action.target)
            .ok_or(ActionError::StaleTarget)?;
        self.calls
            .borrow_mut()
            .push(format!("execute {}", element.name));
        self.opening = !self.in_dialog && element.name == "Clean up";
        let expected = UiEvent {
            source: action.target,
            kind: ChangeKind::Invoked,
        };
        self.pending.push_back(expected);
        Ok(Receipt { expected })
    }

    fn before_action(&mut self, _: &Action) {
        self.calls.borrow_mut().push("before_action".into());
    }

    fn follow_dialog(&mut self) -> Option<String> {
        self.calls.borrow_mut().push("follow_dialog".into());
        if std::mem::take(&mut self.opening) {
            self.in_dialog = true;
            return Some("Clean up".into());
        }
        None
    }
}

#[test]
fn the_cli_follows_a_dialog_its_click_opened_and_asks_for_its_risky_ok() {
    let dir = TestDir::new("cli-dialog");
    let calls = Rc::new(RefCell::new(Vec::new()));
    let mut session = AppSession::new(
        Box::new(CleanUpDriver {
            in_dialog: false,
            opening: false,
            pending: VecDeque::new(),
            calls: calls.clone(),
        }),
        Box::new(FixedPolicy),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills.txt")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_secs(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [false]);

    assert_eq!(
        session.run_spoken_request("click Clean up then click OK", &mut io),
        std::process::ExitCode::SUCCESS,
        "a simulated target exits cleanly"
    );

    assert_eq!(
        io.stdout,
        [
            "Verified: invoked Clean up (simulated; no desktop changes).",
            "Stopped: confirmation required (Delete) and not approved.",
        ]
    );
    assert_eq!(io.confirm_prompts.len(), 1);
    assert!(
        io.confirm_prompts[0].contains("invoke 'OK'"),
        "{:?}",
        io.confirm_prompts
    );
    assert_eq!(
        calls.borrow().as_slice(),
        ["before_action", "execute Clean up", "follow_dialog"]
    );
}

/// A desktop window whose gestures run in memory, so the CLI's gesture reports can
/// be read without a desktop.
struct GestureDesk {
    gestures: howlpc::actions::gesture::FixtureGestures,
    snapshot: Snapshot,
    log: Rc<RefCell<Vec<howlpc::actions::gesture::FixtureStep>>>,
    foreground: Rc<RefCell<Option<bool>>>,
}

impl GestureDesk {
    fn new() -> Self {
        use howlpc::actions::gesture::{FixtureGestures, MenuSource};
        let snapshot = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: ["File", "Report", "Archive"]
                .iter()
                .enumerate()
                .map(|(id, name)| Element {
                    reference: ElementRef {
                        snapshot: 1,
                        id: id as u64,
                    },
                    role: Role::Other,
                    name: (*name).into(),
                })
                .collect(),
        };
        Self {
            gestures: FixtureGestures::new(
                snapshot.clone(),
                vec![(
                    MenuSource::Opener(ElementRef { snapshot: 1, id: 0 }),
                    vec!["Save as".into()],
                )],
            ),
            snapshot,
            log: Rc::default(),
            foreground: Rc::default(),
        }
    }
}

impl UiDriver for GestureDesk {
    fn label(&self) -> &str {
        "gesture-desk"
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn snapshot(&mut self) -> Snapshot {
        self.snapshot.clone()
    }

    fn discard_pending(&mut self) {}

    fn next_event(&mut self, _timeout: Duration) -> Option<UiEvent> {
        None
    }

    fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        Err(ActionError::Unavailable)
    }

    fn gestures(&mut self) -> Option<&mut dyn howlpc::actions::gesture::GestureExecutor> {
        *self.log.borrow_mut() = self.gestures.log.clone();
        *self.foreground.borrow_mut() = self.gestures.foreground_allowed;
        Some(&mut self.gestures)
    }
}

#[test]
fn the_cli_describes_gestures_and_a_menu_without_the_item_in_their_own_words() {
    let dir = TestDir::new("gesture-cli");
    let desk = GestureDesk::new();
    let (log, foreground) = (desk.log.clone(), desk.foreground.clone());
    let mut session = AppSession::new(
        Box::new(desk),
        Box::new(FixedPolicy),
        Box::new(RecordingOverlay::default()),
        Box::new(howlpc::ocr::NoOcr),
        Box::new(howlpc::brain::DisabledBrain),
        CredentialStore::default(),
        FileSkills::open(dir.0.join("skills")).unwrap(),
        Route::BackgroundOnly,
        Duration::from_millis(1),
    );
    let mut io = ScriptedIo::new(Vec::<&str>::new(), [true, true]);

    let report = session.run_command("drag Report to Archive", &mut io);
    assert!(matches!(report, StepReport::Gesture { .. }), "{report:?}");
    let report = session.run_command("choose Open from the File menu", &mut io);
    assert!(
        matches!(report, StepReport::NoSuchItem { several: false, .. }),
        "{report:?}"
    );
    assert_eq!(
        session.run_spoken_request("drag Report to Archive", &mut io),
        std::process::ExitCode::SUCCESS
    );
    let _ = session.run_spoken_request("choose Open from the File menu", &mut io);
    session.run_command("right-click Report", &mut io);
    assert_eq!(
        *foreground.borrow(),
        Some(false),
        "without --allow-foreground a gesture may not take the foreground"
    );
    assert!(
        log.borrow()
            .contains(&howlpc::actions::gesture::FixtureStep::Dragged(
                ElementRef { snapshot: 1, id: 1 },
                ElementRef { snapshot: 1, id: 2 },
            ))
    );
    assert!(io.stdout.iter().any(|line| line.contains("\"Report\"")
        && line.contains("\"Archive\"")
        && line.starts_with("Verified:")));
    assert!(io.stdout.iter().any(|line| line.contains("\"Open\"")
        && line.contains("\"File\"")
        && line.contains("The menu opened, but no item has that name.")));
}
