#[cfg(windows)]
#[path = "voice_harness/windows.rs"]
mod windows;

use std::time::Duration;

use howlpc::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    planner::{
        Clock,
        early::{Early, EarlyStart},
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

/// The final transcript of one recording, run as a task, with the clock readings
/// that time it.
struct Handled {
    transcript: String,
    success: bool,
    outcome: String,
    dispatched: Option<String>,
    early: Early,
    transcribed: Duration,
    first_action: Option<Duration>,
    finished: Duration,
}

/// Watches the words so far while push-to-talk is held, as the tray does, and
/// dispatches an early open of a safe app once they settle.
struct Listening<'a> {
    clock: &'a dyn Clock,
    words: String,
    early: EarlyStart,
    /// The app opened early and when it was dispatched.
    opened: Option<(String, Duration)>,
}

impl<'a> Listening<'a> {
    fn new(clock: &'a dyn Clock, settle: Duration) -> Self {
        Self {
            clock,
            words: String::new(),
            early: EarlyStart::new(settle),
            opened: None,
        }
    }

    /// Polls the recognizer once. Returns whether the words changed.
    fn poll(
        &mut self,
        voice: &mut impl VoiceInput,
        dispatch: &dyn Fn(),
    ) -> Result<bool, VoiceUnavailable> {
        let partial = voice.poll_partial()?;
        if let Some(words) = &partial {
            self.words.clone_from(words);
        }
        if let Some(app) = self.early.hear(&self.words, self.clock.now()) {
            self.opened = Some((app, self.clock.now()));
            dispatch();
        }
        Ok(partial.is_some())
    }
}

/// Releases push-to-talk, runs the final transcript as a task and reads `clock`
/// when the transcript is ready, when the first action is dispatched and when
/// the task has finished or failed. An early open counts as the first action
/// only when the final words keep it. `dispatch` runs inside each dispatch, so a
/// test can make it take time.
fn handle(
    voice: &mut impl VoiceInput,
    listening: Listening,
    target: &str,
    clock: &dyn Clock,
    dispatch: &dyn Fn(),
) -> Result<Handled, VoiceUnavailable> {
    let transcript = voice.release_and_transcribe()?.unwrap_or_default();
    let transcribed = clock.now();
    let early = listening.early.finish(&transcript);
    let run = run_task(&transcript, target, clock, dispatch);
    let first_action = match (&early, listening.opened) {
        (Early::Kept(_), Some((_, at))) => Some(at),
        _ => run.first_action,
    };
    Ok(Handled {
        transcript,
        success: run.success,
        outcome: run.outcome,
        dispatched: run.dispatched,
        early,
        transcribed,
        first_action,
        finished: clock.now(),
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
            finished_ms: since_speech(handled.finished),
        }
    }

    fn outcome(&self) -> &'static str {
        if self.done { "done" } else { "failed" }
    }
}

const SPEED_COLUMNS: [&str; 4] = [
    "speech start",
    "speech end",
    "first action",
    "done or failed",
];

fn speed_cells(speed: &Speed) -> [Option<u128>; 4] {
    [
        Some(speed.speech_start_ms),
        Some(speed.speech_end_ms),
        speed.first_action_ms,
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
        "recording,outcome,speech_start_ms,speech_end_ms,first_action_ms,finished_ms\n",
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
    first_action: Option<Duration>,
}

struct RecordedExecutor<'a> {
    fixture: FixtureExecutor,
    action: Option<Action>,
    clock: &'a dyn Clock,
    first_action: Option<Duration>,
    dispatch: &'a dyn Fn(),
}

impl ActionExecutor for RecordedExecutor<'_> {
    fn is_simulated(&self) -> bool {
        self.fixture.is_simulated()
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.first_action.get_or_insert(self.clock.now());
        self.action = Some(action.clone());
        (self.dispatch)();
        self.fixture.execute(action, route)
    }
}

fn run_task(transcript: &str, target: &str, clock: &dyn Clock, dispatch: &dyn Fn()) -> TaskRun {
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
        clock,
        first_action: None,
        dispatch,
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
        first_action: actions.first_action,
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
    /// dispatch takes 15 ms and is noted with the time it started.
    fn talk(
        id: &str,
        script: &[(u64, &'static str)],
        transcript: &'static str,
        target: &str,
    ) -> (Speed, Handled, Vec<Duration>) {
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
        let dispatched = std::cell::RefCell::new(Vec::new());
        let dispatch = || {
            dispatched.borrow_mut().push(clock.now());
            clock.advance(ms(15));
        };
        let mut listening = Listening::new(&clock, ms(300));
        voice.press_to_talk().unwrap();
        let start = clock.now();
        clock.advance(ms(180));
        let speech_start = clock.now();
        while !voice.partials.is_empty() {
            listening.poll(&mut voice, &dispatch).unwrap();
        }
        let speech_end = clock.now();
        for _ in 0..18 {
            clock.advance(ms(10));
            listening.poll(&mut voice, &dispatch).unwrap();
        }
        let handled = handle(&mut voice, listening, target, &clock, &dispatch).unwrap();
        let heard = Heard {
            listening: start,
            speech_start,
            speech_end,
        };
        let speed = Speed::new(id, heard, &handled);
        (speed, handled, dispatched.into_inner())
    }

    fn time(id: &str, transcript: &'static str, target: &str) -> (Speed, Handled) {
        let script = [(250, "click"), (300, "click s"), (200, transcript)];
        let (speed, handled, _) = talk(id, &script, transcript, target);
        (speed, handled)
    }

    #[test]
    fn times_each_outcome_from_speech_start_on_one_clock() {
        // Speech runs 750 ms, the post-speech window 180 ms and decoding 40 ms,
        // so the transcript is ready 970 ms after speech starts; each dispatch
        // takes 15 ms.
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
    fn a_settled_safe_open_is_the_first_action_before_the_final_words() {
        // "open notepad" settles 300 ms after it is heard, at 850 ms. The early
        // open takes 15 ms, so speech ends at 1165 ms and the transcript is
        // ready at 1385 ms.
        let script = [(250, "open"), (300, "open notepad"), (600, "open notepad")];
        let (speed, handled, dispatched) = talk("notepad", &script, "open notepad", "Notepad");
        assert_eq!(handled.early, Early::Kept("notepad".into()));
        assert_eq!(speed.first_action_ms, Some(850));
        assert_eq!(speed.speech_end_ms, 1_165);
        assert!(speed.done);
        assert_eq!(handled.transcribed, ms(1_000 + 180 + 1_385));
        assert_eq!(dispatched.len(), 2, "the early open, then the final step");
        assert!(dispatched[0] < handled.transcribed);
        assert!(dispatched[1] >= handled.transcribed);
    }

    #[test]
    fn nothing_but_a_safe_open_is_dispatched_before_the_final_words() {
        // Each stream settles for a whole second before release.
        let cases = [
            ("type", "type hello", None),
            ("click", "click save", None),
            ("send", "click send", None),
            ("delete", "delete the file", None),
            ("install", "install notepad", None),
            ("terminal", "open the terminal", None),
            ("answer", "yes", None),
            ("pay", "pay the invoice", None),
            (
                "open-then-type",
                "open notepad and type hello",
                Some("notepad"),
            ),
            ("type-then-open", "type hello and open notepad", None),
        ];
        for (id, words, early) in cases {
            let script = [(250, words), (1_000, words)];
            let (_, handled, dispatched) = talk(id, &script, "click save", "Save");
            let before: Vec<_> = dispatched
                .iter()
                .filter(|&&at| at < handled.transcribed)
                .collect();
            assert_eq!(before.len(), usize::from(early.is_some()), "{id}");
            let expected = early.map_or(Early::None, |app| Early::Dropped(app.into()));
            assert_eq!(handled.early, expected, "{id}");
        }
    }

    #[test]
    fn a_correction_drops_the_early_open_and_the_final_words_run() {
        let script = [
            (250, "open excel"),
            (350, "open excel"),
            (300, "open excel no word"),
        ];
        let (speed, handled, dispatched) = talk("correction", &script, "open word", "Word");
        assert_eq!(handled.early, Early::Dropped("excel".into()));
        assert_eq!(dispatched.len(), 2);
        assert!(dispatched[0] < handled.transcribed);
        // Speech ends at 915 ms (the early open took 15), so the final step
        // starts with the transcript at 1135 ms.
        assert_eq!(
            speed.first_action_ms,
            Some(1_135),
            "the final step, not the early open"
        );
        assert!(speed.done, "the corrected words ran");
        assert!(handled.dispatched.is_some());
    }

    fn speed(id: &str, done: bool, times: [u128; 3], first_action_ms: Option<u128>) -> Speed {
        Speed {
            recording: id.into(),
            done,
            speech_start_ms: times[0],
            speech_end_ms: times[1],
            first_action_ms,
            finished_ms: times[2],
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
            speed("tts-save", true, [190, 800, 1_010], Some(990)),
            speed("us-terminal", false, [200, 1_400, 1_620], None),
        ];
        assert_eq!(
            speed_table(&speeds),
            "Times in ms: speech start after listening began, the rest after speech start.\n\
             recording    outcome  speech start  speech end  first action  done or failed\n\
             tts-save     done              190         800           990            1010\n\
             us-terminal  failed            200        1400             -            1620\n\
             median                         195        1100           990            1315\n"
        );
        let empty = speed_table(&[]);
        let last = empty.lines().last().unwrap();
        assert_eq!(
            last.split_whitespace().collect::<Vec<_>>(),
            ["median", "-", "-", "-", "-"]
        );
    }

    #[test]
    fn csv_holds_only_ids_outcomes_and_times() {
        let speeds = [
            speed("tts-save", true, [190, 800, 1_010], Some(990)),
            speed("odd, \"id\"", false, [200, 1_400, 1_620], None),
        ];
        assert_eq!(
            speed_csv(&speeds),
            "recording,outcome,speech_start_ms,speech_end_ms,first_action_ms,finished_ms\n\
             tts-save,done,190,800,990,1010\n\
             \"odd, \"\"id\"\"\",failed,200,1400,,1620\n"
        );
        let (timed, handled) = time("tts-save", "click save", "Save");
        let csv = speed_csv(&[timed]);
        assert!(!csv.contains(&handled.transcript), "{csv}");
        assert!(!csv.to_lowercase().contains("click"), "{csv}");
    }

    #[test]
    fn task_requires_the_intended_action_even_when_the_decoy_was_verified() {
        let clock = FakeClock::default();
        assert!(run_task("click save", "Save", &clock, &|| {}).success);
        let run = run_task("click cancel", "Save", &clock, &|| {});
        assert!(!run.success);
        assert_eq!(run.outcome, "Completed(Verified)");
        assert!(run.dispatched.is_some());
        assert!(!run_task("", "Save", &clock, &|| {}).success);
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
