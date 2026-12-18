#[cfg(windows)]
#[path = "voice_harness/windows.rs"]
mod windows;

use std::{cell::RefCell, time::Duration};

use howlpc::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
        desktop::{
            AppSpec, DesktopAction, DesktopError, DesktopExecutor, DesktopReport, FixtureDesktop,
            WindowInfo,
        },
        open::{self, InstalledApp, KnownFolder, Places},
    },
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    planner::{
        Clock,
        early::{self, Early, EarlyStart},
    },
    safety::FixedPolicy,
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
    voice::contract::{VoiceInput, VoiceUnavailable},
};

const TARGET: ElementRef = ElementRef { snapshot: 1, id: 1 };
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
        .map(|word| word.replace(['\'', '’'], "").to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}

fn word_errors(reference: &[String], hypothesis: &[String]) -> usize {
    let mut row: Vec<_> = (0..=hypothesis.len()).collect();
    for (i, expected) in reference.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, actual) in hypothesis.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (diagonal + usize::from(expected != actual)).min(1 + above.min(row[j]));
            diagonal = above;
        }
    }
    row[hypothesis.len()]
}

/// Readings of one monotonic clock taken while one recording plays.
#[derive(Clone, Copy)]
struct Heard {
    listening: Duration,
    speech_start: Duration,
    speech_end: Duration,
}

/// A call the operator received: an app opened through the desktop, or an action on a
/// control, with when it arrived and whether it worked.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Received {
    at: Duration,
    call: Call,
    worked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Desktop(DesktopAction),
    Action(Action),
}

/// Everything that reaches the desktop or the controls goes through here, each call
/// noted with when it was received and whether it worked. `dispatch` runs inside each
/// call, so a test can make it take time.
struct Operator<'a> {
    clock: &'a dyn Clock,
    dispatch: &'a dyn Fn(),
    calls: RefCell<Vec<Received>>,
}

impl<'a> Operator<'a> {
    fn new(clock: &'a dyn Clock, dispatch: &'a dyn Fn()) -> Self {
        Self {
            clock,
            dispatch,
            calls: RefCell::default(),
        }
    }

    fn record(&self, at: Duration, call: Call, worked: bool) {
        self.calls.borrow_mut().push(Received { at, call, worked });
        (self.dispatch)();
    }

    fn calls(&self) -> Vec<Received> {
        self.calls.borrow().clone()
    }

    /// When the operator received its first call at or after `from`.
    fn first_from(&self, from: Duration) -> Option<Duration> {
        self.calls
            .borrow()
            .iter()
            .map(|received| received.at)
            .find(|at| *at >= from)
    }

    /// When the operator received its first call that worked at or after `from`.
    fn first_worked_from(&self, from: Duration) -> Option<Duration> {
        self.calls
            .borrow()
            .iter()
            .filter(|received| received.worked)
            .map(|received| received.at)
            .find(|at| *at >= from)
    }
}

/// The PC the early rule resolves against, as the tray's `NativeDesktop` would: the
/// open windows, and the spoken names that have a program.
#[derive(Clone, Default)]
struct EarlyPc {
    windows: Vec<WindowInfo>,
    programs: Vec<String>,
}

impl Places for EarlyPc {
    fn windows(&self) -> Result<Vec<WindowInfo>, DesktopError> {
        Ok(self.windows.clone())
    }

    fn installed(&self) -> Vec<InstalledApp> {
        Vec::new()
    }

    fn known_folder(&self, _folder: KnownFolder) -> Option<std::path::PathBuf> {
        None
    }

    fn exists(&self, _path: &str) -> bool {
        false
    }

    fn program(&self, name: &str) -> Result<std::path::PathBuf, DesktopError> {
        self.programs
            .iter()
            .find(|program| program.eq_ignore_ascii_case(name))
            .map(|program| std::path::PathBuf::from(format!("/fixture/{program}.exe")))
            .ok_or(DesktopError::AppNotFound)
    }

    fn app_id(&self, _window: &WindowInfo) -> Option<String> {
        None
    }
}

/// The everyday apps the recordings name, so an early open finds them.
const APPS: &[(&str, &str)] = &[
    ("notepad.exe", "Untitled - Notepad"),
    ("excel.exe", "Book1 - Excel"),
    ("winword.exe", "Document1 - Word"),
];

/// The desktop as the operator sees it: every call is recorded, then carried out on an
/// in-memory desktop.
struct OperatorDesktop<'a> {
    operator: &'a Operator<'a>,
    fixture: FixtureDesktop,
}

impl DesktopExecutor for OperatorDesktop<'_> {
    fn is_simulated(&self) -> bool {
        true
    }

    fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
        let at = self.operator.clock.now();
        let result = self.fixture.execute(action);
        let worked = match &result {
            Ok(DesktopReport::Opened(report)) => report.window.is_some(),
            Ok(_) => true,
            Err(_) => false,
        };
        self.operator
            .record(at, Call::Desktop(action.clone()), worked);
        result
    }
}

/// Watches the words so far while push-to-talk is held, as the tray does, and starts a
/// safe step through the operator once the normal resolution allows one: an early step
/// can only be an app launch or a window switch, resolved the same way as the final one.
struct Listening<'a> {
    clock: &'a dyn Clock,
    words: String,
    early: Option<EarlyStart>,
    desktop: OperatorDesktop<'a>,
    pc: EarlyPc,
}

impl<'a> Listening<'a> {
    fn resolving(
        operator: &'a Operator<'a>,
        settle: Duration,
        request: early::Request,
        pc: EarlyPc,
    ) -> Self {
        let programs = APPS
            .iter()
            .map(|(program, title)| ((*program).to_owned(), (*title).to_owned()));
        Self {
            clock: operator.clock,
            words: String::new(),
            early: EarlyStart::for_request(request, settle),
            desktop: OperatorDesktop {
                operator,
                fixture: FixtureDesktop::new(programs),
            },
            pc,
        }
    }

    /// Polls the recognizer once. Returns whether the words changed.
    fn poll(&mut self, voice: &mut impl VoiceInput) -> Result<bool, VoiceUnavailable> {
        let partial = voice.poll_partial()?;
        if let Some(words) = &partial {
            self.words.clone_from(words);
        }
        let Self {
            clock,
            words,
            early,
            desktop,
            pc,
        } = self;
        let step = early.as_mut().and_then(|early| {
            early.hear(words, clock.now(), &|name, switch_only| {
                let opening = open::resolve(name, pc).ok();
                // The fixture programs stand for installed programs in protected places.
                early::early_step(name, switch_only, opening.as_ref(), &|_| true)
            })
        });
        if let Some(step) = step {
            early::open(desktop, &step, OPEN_TIMEOUT);
        }
        Ok(partial.is_some())
    }

    /// The final words decide what the early step was worth.
    fn finish(self, final_words: &str) -> Early {
        self.early
            .map_or(Early::None, |early| early.finish(final_words))
    }
}

fn program_stem(program: &str) -> String {
    program.strip_suffix(".exe").unwrap_or(program).to_owned()
}

/// The PC the harness resolves against by default: the fixture's apps are installed.
fn fixture_pc() -> EarlyPc {
    EarlyPc {
        programs: APPS
            .iter()
            .map(|(program, _)| program_stem(program))
            .collect(),
        windows: Vec::new(),
    }
}

/// The final transcript of one recording, run as a task, with the clock readings
/// that time it.
struct Handled {
    transcript: String,
    success: bool,
    outcome: String,
    dispatched: Option<String>,
    early: Early,
    transcribed: Duration,
    /// When the operator received the first call that counts: the early step when the
    /// final words keep it and it worked, otherwise the final step's first call.
    first_action: Option<Duration>,
    /// When the operator received the final step's first call, as it would without any
    /// early start: the same recording's own baseline.
    final_action: Option<Duration>,
    finished: Duration,
    /// Every call the operator received, in order.
    calls: Vec<Received>,
}

/// Releases push-to-talk, runs the final transcript as a task and reads the clock
/// when the transcript is ready, when the operator receives the first call and when
/// the task has finished or failed.
fn handle(
    voice: &mut impl VoiceInput,
    listening: Listening,
    target: &str,
    operator: &Operator,
) -> Result<Handled, VoiceUnavailable> {
    let transcript = voice.release_and_transcribe()?.unwrap_or_default();
    let transcribed = operator.clock.now();
    let early = listening.finish(&transcript);
    let run = run_task(&transcript, target, operator);
    let final_action = operator.first_from(transcribed);
    let first_action = match early {
        Early::Kept(_) => operator.first_worked_from(Duration::ZERO).or(final_action),
        _ => final_action,
    };
    Ok(Handled {
        transcript,
        success: run.success,
        outcome: run.outcome,
        dispatched: run.dispatched,
        early,
        transcribed,
        first_action,
        final_action,
        finished: operator.clock.now(),
        calls: operator.calls(),
    })
}

/// One recording's speed, keyed by its id. Holds no audio and no transcript.
#[derive(Debug, PartialEq, Eq)]
struct Speed {
    recording: String,
    done: bool,
    /// Milliseconds from when the harness began listening to when speech started.
    speech_start_ms: u128,
    /// The rest are milliseconds from when speech started.
    speech_end_ms: u128,
    first_action_ms: Option<u128>,
    /// The final step's first call, as without any early start.
    final_action_ms: Option<u128>,
    finished_ms: u128,
}

impl Speed {
    fn new(recording: &str, heard: Heard, handled: &Handled) -> Self {
        let since_speech = |at: Duration| at.saturating_sub(heard.speech_start).as_millis();
        Self {
            recording: recording.into(),
            done: handled.success,
            speech_start_ms: heard
                .speech_start
                .saturating_sub(heard.listening)
                .as_millis(),
            speech_end_ms: since_speech(heard.speech_end),
            first_action_ms: handled.first_action.map(since_speech),
            final_action_ms: handled.final_action.map(since_speech),
            finished_ms: since_speech(handled.finished),
        }
    }

    fn outcome(&self) -> &'static str {
        if self.done { "done" } else { "failed" }
    }
}

const SPEED_COLUMNS: [&str; 5] = [
    "speech start",
    "speech end",
    "first action",
    "without early",
    "done or failed",
];

fn speed_cells(speed: &Speed) -> [Option<u128>; 5] {
    [
        Some(speed.speech_start_ms),
        Some(speed.speech_end_ms),
        speed.first_action_ms,
        speed.final_action_ms,
        Some(speed.finished_ms),
    ]
}

/// The median of the recordings that have a value, or `None` when none has.
fn median(mut values: Vec<u128>) -> Option<f64> {
    values.sort_unstable();
    let middle = values.len() / 2;
    match values.len() {
        0 => None,
        len if len % 2 == 1 => Some(values[middle] as f64),
        _ => Some((values[middle - 1] + values[middle]) as f64 / 2.0),
    }
}

fn speed_table(speeds: &[Speed]) -> String {
    let cell = |value: Option<String>| value.unwrap_or_else(|| "-".into());
    let mut rows = vec![
        ["recording", "outcome"]
            .into_iter()
            .chain(SPEED_COLUMNS)
            .map(String::from)
            .collect::<Vec<_>>(),
    ];
    for speed in speeds {
        rows.push(
            [speed.recording.clone(), speed.outcome().into()]
                .into_iter()
                .chain(speed_cells(speed).map(|ms| cell(ms.map(|ms| ms.to_string()))))
                .collect(),
        );
    }
    rows.push(
        ["median".to_string(), String::new()]
            .into_iter()
            .chain((0..SPEED_COLUMNS.len()).map(|column| {
                let values = speeds.iter().filter_map(|s| speed_cells(s)[column]);
                cell(median(values.collect()).map(|ms| ms.to_string()))
            }))
            .collect(),
    );
    let widths: Vec<_> = (0..rows[0].len())
        .map(|column| rows.iter().map(|row| row[column].len()).max().unwrap_or(0))
        .collect();
    let mut table = String::from(
        "Times in ms: speech start after listening began, the rest after speech start.\n",
    );
    for row in rows {
        let line: Vec<_> = row
            .iter()
            .zip(&widths)
            .enumerate()
            .map(|(column, (text, &width))| match column {
                0 | 1 => format!("{text:<width$}"),
                _ => format!("{text:>width$}"),
            })
            .collect();
        table.push_str(line.join("  ").trim_end());
        table.push('\n');
    }
    table
}

fn speed_csv(speeds: &[Speed]) -> String {
    let mut csv = String::from(
        "recording,outcome,speech_start_ms,speech_end_ms,first_action_ms,final_action_ms,finished_ms\n",
    );
    for speed in speeds {
        let id = if speed.recording.contains([',', '"', '\r', '\n']) {
            format!("\"{}\"", speed.recording.replace('"', "\"\""))
        } else {
            speed.recording.clone()
        };
        let times: Vec<_> = speed_cells(speed)
            .map(|ms| ms.map(|ms| ms.to_string()).unwrap_or_default())
            .into();
        csv.push_str(&format!("{id},{},{}\n", speed.outcome(), times.join(",")));
    }
    csv
}

struct TaskRun {
    success: bool,
    outcome: String,
    dispatched: Option<String>,
}

struct RecordedExecutor<'a> {
    fixture: FixtureExecutor,
    action: Option<Action>,
    operator: &'a Operator<'a>,
}

impl ActionExecutor for RecordedExecutor<'_> {
    fn is_simulated(&self) -> bool {
        self.fixture.is_simulated()
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.action = Some(action.clone());
        let at = self.operator.clock.now();
        let result = self.fixture.execute(action, route);
        self.operator
            .record(at, Call::Action(action.clone()), result.is_ok());
        result
    }
}

fn run_task(transcript: &str, target: &str, operator: &Operator) -> TaskRun {
    let decoy = if target.eq_ignore_ascii_case("Cancel") {
        "Save"
    } else {
        "Cancel"
    };
    let snapshot = Snapshot {
        version: TARGET.snapshot,
        quality: TreeQuality::Usable,
        elements: [target, decoy]
            .into_iter()
            .enumerate()
            .map(|(index, name)| Element {
                reference: ElementRef {
                    id: TARGET.id + index as u64,
                    ..TARGET
                },
                role: Role::Button,
                name: name.into(),
            })
            .collect(),
    };
    let mut events = FixtureUi::default();
    let mut actions = RecordedExecutor {
        fixture: FixtureExecutor::new(snapshot.clone(), events.event_sink()),
        action: None,
        operator,
    };
    let outcome = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    }
    .run_step(transcript, Duration::from_millis(200));
    let expected = Action {
        target: TARGET,
        operation: Operation::Invoke,
    };
    TaskRun {
        success: actions.action.as_ref() == Some(&expected)
            && outcome == StepOutcome::Completed(Verification::Verified),
        outcome: format!("{outcome:?}"),
        dispatched: actions.action.map(|action| format!("{action:?}")),
    }
}

#[cfg(test)]
mod speed_tests {
    use std::collections::VecDeque;

    use howlpc::planner::fakes::FakeClock;

    use super::*;

    const fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    const TICK: Duration = ms(10);

    /// Push-to-talk that replays scripted partial transcripts, each after a
    /// fixed time on the fake clock, then the final transcript after decoding.
    struct ScriptedVoice {
        clock: FakeClock,
        partials: VecDeque<(Duration, &'static str)>,
        decode: Duration,
        transcript: &'static str,
    }

    impl VoiceInput for ScriptedVoice {
        fn press_to_talk(&mut self) -> Result<(), VoiceUnavailable> {
            Ok(())
        }

        /// Each poll takes 10 ms, like the live harness's polling; a partial
        /// arrives on the poll that its delay ends on.
        fn poll_partial(&mut self) -> Result<Option<String>, VoiceUnavailable> {
            let Some((after, _)) = self.partials.front_mut() else {
                return Ok(None);
            };
            self.clock.advance(TICK);
            *after = after.saturating_sub(TICK);
            if !after.is_zero() {
                return Ok(None);
            }
            Ok(self.partials.pop_front().map(|(_, text)| text.into()))
        }

        fn release_and_transcribe(&mut self) -> Result<Option<String>, VoiceUnavailable> {
            self.clock.advance(self.decode);
            Ok(Some(self.transcript.into()))
        }
    }

    /// Plays one scripted recording the way the live harness does: listen, lead
    /// in, speak (each partial after its delay in ms), trail off, release. Each
    /// call the operator receives takes 15 ms.
    fn talk_with(
        id: &str,
        script: &[(u64, &'static str)],
        transcript: &'static str,
        target: &str,
        request: early::Request,
        pc: EarlyPc,
    ) -> (Speed, Handled) {
        let clock = FakeClock::default();
        clock.advance(ms(1_000));
        let mut voice = ScriptedVoice {
            clock: clock.clone(),
            partials: script
                .iter()
                .map(|&(after, text)| (ms(after), text))
                .collect(),
            decode: ms(40),
            transcript,
        };
        let dispatch = || clock.advance(ms(15));
        let operator = Operator::new(&clock, &dispatch);
        let mut listening = Listening::resolving(&operator, ms(300), request, pc);
        voice.press_to_talk().unwrap();
        let start = clock.now();
        clock.advance(ms(180));
        let speech_start = clock.now();
        while !voice.partials.is_empty() {
            listening.poll(&mut voice).unwrap();
        }
        let speech_end = clock.now();
        for _ in 0..18 {
            clock.advance(TICK);
            listening.poll(&mut voice).unwrap();
        }
        let handled = handle(&mut voice, listening, target, &operator).unwrap();
        let heard = Heard {
            listening: start,
            speech_start,
            speech_end,
        };
        (Speed::new(id, heard, &handled), handled)
    }

    fn talk(
        id: &str,
        script: &[(u64, &'static str)],
        transcript: &'static str,
        target: &str,
        request: early::Request,
    ) -> (Speed, Handled) {
        talk_with(id, script, transcript, target, request, fixture_pc())
    }

    fn time(id: &str, transcript: &'static str, target: &str) -> (Speed, Handled) {
        let script = [(250, "click"), (300, "click s"), (200, transcript)];
        talk(id, &script, transcript, target, early::Request::default())
    }

    /// The early launch of `app` as the operator receives it: the normal open's
    /// resolution, not just the spoken name.
    fn opens(app: &str) -> Call {
        Call::Desktop(DesktopAction::Open {
            app: AppSpec::Path(std::path::PathBuf::from(format!("/fixture/{app}.exe"))),
            timeout: OPEN_TIMEOUT,
        })
    }

    #[test]
    fn times_each_outcome_from_speech_start_on_one_clock() {
        // Speech runs 750 ms, the post-speech window 180 ms and decoding 40 ms,
        // so the transcript is ready 970 ms after speech starts; each call takes
        // 15 ms.
        let cases = [
            ("done", "click save", "Save", true, Some(970), 985),
            ("decoy", "click cancel", "Save", false, Some(970), 985),
            ("silent", "", "Save", false, None, 970),
        ];
        for (id, transcript, target, done, first_action_ms, finished_ms) in cases {
            let (speed, handled) = time(id, transcript, target);
            assert_eq!(
                speed,
                Speed {
                    recording: id.into(),
                    done,
                    speech_start_ms: 180,
                    speech_end_ms: 750,
                    first_action_ms,
                    final_action_ms: first_action_ms,
                    finished_ms,
                },
                "{id}"
            );
            assert_eq!(handled.transcript, transcript, "{id}");
            assert_eq!(
                handled.dispatched.is_some(),
                first_action_ms.is_some(),
                "{id}"
            );
            assert_eq!(
                handled.outcome == "Completed(Verified)",
                first_action_ms.is_some(),
                "{id}"
            );
            assert_eq!(handled.transcribed, ms(1_000 + 180 + 970), "{id}");
        }
    }

    #[test]
    fn a_settled_safe_open_reaches_the_operator_before_the_final_words() {
        // "open notepad" settles 300 ms after it is last heard, at 850 ms; the call
        // itself takes 15 ms, and the final step's call comes at 1385 ms.
        let script = [(250, "open"), (300, "open notepad"), (600, "open notepad")];
        let (speed, handled) = talk(
            "notepad",
            &script,
            "open notepad",
            "Notepad",
            early::Request::default(),
        );
        assert_eq!(handled.early, Early::Kept("notepad".into()));
        assert_eq!(handled.calls[0].call, opens("notepad"));
        assert_eq!(handled.calls[0].at, ms(2_030));
        assert_eq!(speed.first_action_ms, Some(850), "the operator's call");
        assert_eq!(speed.final_action_ms, Some(1_385));
        assert_eq!(speed.speech_end_ms, 1_165);
        assert!(speed.done);
        assert_eq!(
            handled.calls.len(),
            2,
            "the early open, then the final step"
        );
        assert!(matches!(handled.calls[1].call, Call::Action(_)));
    }

    /// A stream that settles for a whole second before release: any step the early
    /// start allowed would certainly have reached the operator.
    fn settled(words: &'static str, request: early::Request) -> (Speed, Handled) {
        let script = [(250, words), (1_000, words)];
        talk(words, &script, words, "Save", request)
    }

    #[test]
    fn early_steps_are_seen_by_the_operator() {
        // The early path is typed as a desktop executor: it can open an app, never
        // act on a control. Every call it makes would still be recorded by the
        // operator, so a changed early decision fails here.
        let plain = early::Request::default();
        let answer = early::Request {
            answers_a_question: true,
            ..plain
        };
        let cases: Vec<(&str, &str, early::Request, Vec<Call>)> = vec![
            ("type", "type hello", plain, vec![]),
            ("click", "click save", plain, vec![]),
            ("send", "click send", plain, vec![]),
            ("delete", "delete the file", plain, vec![]),
            ("install", "install notepad", plain, vec![]),
            ("terminal", "open the terminal", plain, vec![]),
            ("answer-word", "yes", plain, vec![]),
            (
                "open-then-type",
                "open notepad and type hello",
                plain,
                vec![opens("notepad")],
            ),
            (
                "type-then-open",
                "type hello and open notepad",
                plain,
                vec![],
            ),
            ("answering", "open word", answer, vec![]),
        ];
        for (id, words, request, expected) in cases {
            let (_, handled) = settled(words, request);
            assert_eq!(handled.early_calls(), expected, "{id}");
        }
    }

    #[test]
    fn preview_never_opens_an_app_before_go() {
        let (_, handled) = settled(
            "open word",
            early::Request {
                preview: true,
                ..early::Request::default()
            },
        );
        assert_eq!(handled.early, Early::None);
        assert!(handled.early_calls().is_empty(), "{:?}", handled.calls);
    }

    #[test]
    fn a_correction_after_a_clause_break_is_not_credited_to_the_early_open() {
        let words = "open excel and actually wait open word instead";
        let script = [(250, "open excel"), (900, "open excel"), (300, words)];
        let (speed, handled) = talk(
            "corrected",
            &script,
            words,
            "Save",
            early::Request::default(),
        );
        assert_eq!(handled.early, Early::Dropped("excel".into()));
        assert_eq!(
            speed.first_action_ms, speed.final_action_ms,
            "the dropped open is not the first action"
        );
    }

    #[test]
    fn the_harness_does_not_credit_a_failed_early_open() {
        // The PC knows Calculator, but the operator's desktop has no such program, so
        // the early launch fails and must not count as the gain.
        let pc = EarlyPc {
            programs: ["calculator"].map(str::to_owned).to_vec(),
            ..EarlyPc::default()
        };
        let script = [(250, "open calculator"), (600, "open calculator")];
        let (speed, handled) = talk_with(
            "calculator",
            &script,
            "open calculator",
            "Save",
            early::Request::default(),
            pc,
        );
        let attempted = handled
            .calls
            .iter()
            .find(|received| matches!(received.call, Call::Desktop(DesktopAction::Open { .. })))
            .expect("the early open was attempted");
        assert!(!attempted.worked, "the fixture could not open it");
        assert_eq!(
            speed.first_action_ms, speed.final_action_ms,
            "a failed early open is not the gain"
        );
    }

    impl Handled {
        /// The calls the operator received before the final words were ready.
        fn early_calls(&self) -> Vec<Call> {
            self.calls
                .iter()
                .filter(|received| received.at < self.transcribed)
                .map(|received| received.call.clone())
                .collect()
        }
    }

    fn speed(
        id: &str,
        done: bool,
        [speech_start_ms, speech_end_ms, finished_ms]: [u128; 3],
        first_action_ms: Option<u128>,
        final_action_ms: Option<u128>,
    ) -> Speed {
        Speed {
            recording: id.into(),
            done,
            speech_start_ms,
            speech_end_ms,
            first_action_ms,
            final_action_ms,
            finished_ms,
        }
    }

    #[test]
    fn medians_skip_missing_values_and_average_the_middle_pair() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![7]), Some(7.0));
        assert_eq!(median(vec![30, 10, 20]), Some(20.0));
        assert_eq!(median(vec![40, 10, 30, 20]), Some(25.0));
        assert_eq!(median(vec![1, 2]), Some(1.5));
    }

    #[test]
    fn table_prints_every_column_and_its_median() {
        let speeds = [
            speed("tts-save", true, [190, 800, 1_010], Some(990), Some(990)),
            speed("us-terminal", false, [200, 1_400, 1_620], None, None),
        ];
        assert_eq!(
            speed_table(&speeds),
            "Times in ms: speech start after listening began, the rest after speech start.\n\
             recording    outcome  speech start  speech end  first action  without early  done or failed\n\
             tts-save     done              190         800           990            990            1010\n\
             us-terminal  failed            200        1400             -              -            1620\n\
             median                         195        1100           990            990            1315\n"
        );
        let empty = speed_table(&[]);
        let last = empty.lines().last().unwrap();
        assert_eq!(
            last.split_whitespace().collect::<Vec<_>>(),
            ["median", "-", "-", "-", "-", "-"]
        );
    }

    #[test]
    fn csv_holds_only_ids_outcomes_and_times() {
        let speeds = [
            speed("tts-save", true, [190, 800, 1_010], Some(990), Some(990)),
            speed("odd, \"id\"", false, [200, 1_400, 1_620], None, None),
        ];
        assert_eq!(
            speed_csv(&speeds),
            "recording,outcome,speech_start_ms,speech_end_ms,first_action_ms,final_action_ms,finished_ms\n\
             tts-save,done,190,800,990,990,1010\n\
             \"odd, \"\"id\"\"\",failed,200,1400,,,1620\n"
        );
        let (timed, handled) = time("tts-save", "click save", "Save");
        let csv = speed_csv(&[timed]);
        assert!(!csv.contains(&handled.transcript), "{csv}");
        assert!(!csv.to_lowercase().contains("click"), "{csv}");
    }

    #[test]
    fn task_requires_the_intended_action_even_when_the_decoy_was_verified() {
        let clock = FakeClock::default();
        let dispatch = || {};
        let operator = Operator::new(&clock, &dispatch);
        assert!(run_task("click save", "Save", &operator).success);
        let run = run_task("click cancel", "Save", &operator);
        assert!(!run.success);
        assert_eq!(run.outcome, "Completed(Verified)");
        assert!(run.dispatched.is_some());
        assert!(!run_task("", "Save", &operator).success);
    }
}

#[test]
fn normalizes_case_and_punctuation_for_wer() {
    assert_eq!(words("  DON’T, click Save! "), ["dont", "click", "save"]);
    assert_eq!(words(" ' ' … "), Vec::<String>::new());
}

#[test]
fn counts_word_substitutions_insertions_and_deletions() {
    let expected = words("click the save button now");
    assert_eq!(word_errors(&expected, &expected), 0);
    assert_eq!(word_errors(&expected, &[]), 5);
    assert_eq!(
        word_errors(&expected, &words("click the red save button")),
        2
    );
    assert_eq!(word_errors(&words("save"), &words("please save it")), 2);
}
