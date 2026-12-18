//! Safe steps that may start while the user is still talking.
//!
//! While a streaming transcript arrives, the only step that may start before the
//! final words is opening an app the words name, and only an app the planner's
//! trusted safety rules let a model open without asking. Typing, clicking and
//! anything that asks wait for the final transcript. The final words decide
//! whether the early open stands; the early open is never the result.

use std::{
    sync::Arc,
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::actions::desktop::{AppSpec, DesktopAction, DesktopExecutor, LaunchGate, WindowInfo};

use super::{Action, Impact, Op, Snapshot, safety::classify};

/// How long the words so far must stay the same before an early step starts.
/// Vosk's partial transcripts change a word at a time, often 300 ms or more
/// apart mid-sentence, and the last word of a short command such as "Open
/// Notepad" appears only about 100 ms before the speech ends. So the settle
/// time guards against a word still being heard, and the list of safe apps,
/// not the settle time, decides what may open.
pub const SETTLE: Duration = Duration::from_millis(150);

const OPEN_VERBS: &[&[&str]] = &[&["open"], &["launch"], &["start"], &["switch", "to"]];
const ARTICLES: &[&str] = &["the", "a", "an", "my"];
const CLAUSE_BREAKS: &[&str] = &["and", "then"];
/// Words that take back or change what was just said. Final words that hold any of
/// them drop an early open even when they still open the same app first, because the
/// user may be correcting it ("open Excel and actually wait, open Word instead").
const TAKES_BACK: &[&str] = &[
    "actually",
    "wait",
    "instead",
    "sorry",
    "no",
    "nope",
    "not",
    "dont",
    "rather",
    "mean",
    "scratch",
    "never",
    "nevermind",
    "cancel",
    "stop",
    "forget",
    "undo",
    "oops",
    "or",
    "correction",
];

/// The request whose words are being heard, as far as starting early goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// The words answer a question Howl asked, or a clarification that waits.
    pub answers_a_question: bool,
    /// The request runs in preview, where nothing acts until the user picks Go.
    pub preview: bool,
}

/// What the final words make of an early open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Early {
    /// Nothing started early.
    None,
    /// The final words open the same app first, so the early open stands.
    Kept(String),
    /// The final words differ, so the final plan runs without the early open.
    Dropped(String),
}

/// Watches the words so far and says when an early open may start.
#[derive(Debug)]
pub struct EarlyStart {
    settle: Duration,
    /// The words so far and when they last changed.
    heard: Option<(String, Duration)>,
    started: Option<String>,
}

impl EarlyStart {
    /// Watches the words of `request`, or `None` when its words may start nothing
    /// early: an answer to a question waits for the final words, and so does
    /// everything in preview, which runs nothing until the user picks Go.
    pub fn for_request(request: Request, settle: Duration) -> Option<Self> {
        (!request.answers_a_question && !request.preview).then_some(Self {
            settle,
            heard: None,
            started: None,
        })
    }

    /// The words so far, read at `now` on a monotonic clock. Call it whenever the
    /// recognizer is polled, changed or not. Returns the app to open once, when
    /// the words have stayed the same for the settle time and open a safe app.
    pub fn hear(&mut self, words: &str, now: Duration) -> Option<String> {
        let words = words.trim();
        match &self.heard {
            Some((same, _)) if same == words => {}
            _ => self.heard = Some((words.to_owned(), now)),
        }
        if self.started.is_some() {
            return None;
        }
        let (words, since) = self.heard.as_ref()?;
        if now.saturating_sub(*since) < self.settle {
            return None;
        }
        self.started = Some(early_open(words)?);
        self.started.clone()
    }

    /// The final words decide whether the early open stands: only when they open the
    /// same app first and take nothing back anywhere, however they are punctuated.
    pub fn finish(self, final_words: &str) -> Early {
        let Some(app) = self.started else {
            return Early::None;
        };
        if early_open(final_words).as_deref() == Some(app.as_str()) && !takes_back(final_words) {
            Early::Kept(app)
        } else {
            Early::Dropped(app)
        }
    }
}

/// The app an instruction opens first, when starting it before the final words is
/// safe: the first clause is only "open", "launch", "start" or "switch to" and an app
/// name, and the app is one a model may open without asking. Anything else, or
/// anything unclear, is `None`.
pub fn early_open(words: &str) -> Option<String> {
    let clause = first_clause(words)?;
    let mut rest = clause.as_slice();
    if rest.first().map(String::as_str) == Some("please") {
        rest = &rest[1..];
    }
    let verb = OPEN_VERBS.iter().find(|verb| {
        rest.len() > verb.len()
            && rest
                .iter()
                .zip(verb.iter())
                .all(|(word, want)| word == want)
    })?;
    rest = &rest[verb.len()..];
    if rest.len() > 1 && ARTICLES.contains(&rest[0].as_str()) {
        rest = &rest[1..];
    }
    let app = rest.join(" ");
    let action = Action {
        id: 0,
        step: 0,
        op: Op::Open { app: app.clone() },
        confirm: None,
        name: None,
    };
    let nothing = Snapshot {
        version: 0,
        window: String::new(),
        window_id: None,
        controls: Vec::new(),
        focus: None,
    };
    (classify(&action, &nothing) == Impact::Routine).then_some(app)
}

/// The words before the first clause break, lowercased. A clause break is "and",
/// "then" or punctuation between words; an apostrophe or other mark inside a word
/// makes the words unclear, so there is no clause.
fn first_clause(words: &str) -> Option<Vec<String>> {
    let mut clause = Vec::new();
    for raw in words.split_whitespace() {
        let trimmed = raw.trim_end_matches([',', '.', ';', '!', '?', ':']);
        let word = trimmed.to_lowercase();
        if word.is_empty() || !word.chars().all(char::is_alphanumeric) {
            return None;
        }
        if CLAUSE_BREAKS.contains(&word.as_str()) {
            break;
        }
        clause.push(word);
        if trimmed.len() != raw.len() {
            break;
        }
    }
    (!clause.is_empty()).then_some(clause)
}

/// Whether any word of `words`, whatever the punctuation around it, takes back or
/// changes what was said.
fn takes_back(words: &str) -> bool {
    words
        .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .map(|word| word.replace(['\'', '\u{2019}'], "").to_lowercase())
        .any(|word| TAKES_BACK.contains(&word.as_str()))
}

/// The one call an early start makes: open `app` through `desktop`, waiting up to
/// `timeout` for its window. Nothing else is dispatched before the final words.
pub fn open(desktop: &mut dyn DesktopExecutor, app: &str, timeout: Duration) -> Option<WindowInfo> {
    match desktop.execute(&DesktopAction::Open {
        app: AppSpec::Name(app.to_owned()),
        timeout,
    }) {
        Ok(crate::actions::desktop::DesktopReport::Opened(report)) => {
            report.window.map(|(window, _)| window)
        }
        _ => None,
    }
}

/// An app opening on its own thread while listening goes on, with a gate that calls
/// the launch off until its program starts. Dropping it unused calls the launch off,
/// so a correction, Stop or a failed capture never lets a stale app start later.
#[derive(Debug)]
pub struct EarlyOpen {
    app: String,
    gate: Arc<LaunchGate>,
    worker: Option<JoinHandle<Option<WindowInfo>>>,
}

impl EarlyOpen {
    /// Opens `app` through `desktop` on a new thread. `gate` must be the one the
    /// desktop checks before it starts a program.
    pub fn start<D>(desktop: D, gate: Arc<LaunchGate>, app: String, timeout: Duration) -> Self
    where
        D: DesktopExecutor + Send + 'static,
    {
        let name = app.clone();
        let worker = thread::spawn(move || {
            let mut desktop = desktop;
            open(&mut desktop, &name, timeout)
        });
        Self {
            app,
            gate,
            worker: Some(worker),
        }
    }

    /// The app this early start opens.
    pub fn app(&self) -> &str {
        &self.app
    }

    /// The gate that calls this launch off until its program starts.
    pub fn gate(&self) -> Arc<LaunchGate> {
        self.gate.clone()
    }

    /// Calls the launch off. Returns the app when its program had already started.
    pub fn call_off(&self) -> Option<&str> {
        self.gate.call_off().then_some(self.app.as_str())
    }

    /// Waits for the launch to end and returns the window it opened, if any.
    pub fn wait(&mut self) -> Option<WindowInfo> {
        self.worker.take()?.join().ok().flatten()
    }
}

impl Drop for EarlyOpen {
    fn drop(&mut self) {
        self.gate.call_off();
    }
}

/// What Stop reports for a spoken request, given the app an early start had already
/// opened, if any, so the result never claims that nothing ran when an app opened.
pub fn stopped(opened: Option<&str>) -> String {
    match opened {
        Some(app) => format!("Stopped. Howl had already opened {app}; nothing else ran."),
        None => "Stopped. Nothing was run.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };

    use crate::actions::desktop::{
        DesktopError, DesktopExecutor, DesktopReport, FixtureDesktop, LaunchGate,
    };

    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn start(settle: Duration) -> EarlyStart {
        EarlyStart::for_request(Request::default(), settle).unwrap()
    }

    #[test]
    fn only_open_switch_and_focus_start_early() {
        let cases: &[(&str, Option<&str>)] = &[
            ("open notepad", Some("notepad")),
            ("Open Notepad.", Some("notepad")),
            ("please open notepad", Some("notepad")),
            ("open the notepad", Some("notepad")),
            ("launch excel", Some("excel")),
            ("start word", Some("word")),
            ("switch to chrome", Some("chrome")),
            ("open microsoft edge", Some("microsoft edge")),
            ("open word pad", Some("word pad")),
            ("open notepad and type hello", Some("notepad")),
            ("open notepad then click save", Some("notepad")),
            ("open notepad, type hello", Some("notepad")),
            ("open notepad? no", Some("notepad")),
            // Opening, switching (which focuses the running app) start early.
            ("switch to notepad", Some("notepad")),
            // Typing, clicking and anything else waits for the final words.
            ("", None),
            ("open", None),
            ("open the", None),
            ("type hello", None),
            ("click save", None),
            ("click send", None),
            ("pay the invoice", None),
            ("press enter", None),
            // A question, or an answer to one, is never an early open.
            ("yes", None),
            ("what should i do", None),
            ("type hello and open notepad", None),
            ("switch notepad", None),
            ("start", None),
            // Apps that ask first, or that are not known to be safe, wait too.
            ("open the terminal", None),
            ("open a terminal", None),
            ("open cmd", None),
            ("open powershell", None),
            ("start windows terminal", None),
            ("open notepad installer", None),
            ("open setup", None),
            ("open the window", None),
            ("open regedit", None),
            ("start shutdown", None),
            ("open send", None),
            ("delete notepad", None),
            ("install notepad", None),
            // A correction or unclear words in the clause make the app unknown.
            ("open notepad no word", None),
            ("open notepad notepad", None),
            ("don't open notepad", None),
            ("open note-pad", None),
            ("open [unk]", None),
        ];
        for (words, app) in cases {
            assert_eq!(early_open(words).as_deref(), *app, "{words:?}");
        }
    }

    #[test]
    fn words_that_stay_the_same_for_the_settle_time_start_one_early_open() {
        let mut early = start(MS(300));
        assert_eq!(early.hear("open", MS(0)), None);
        assert_eq!(early.hear("open notepad", MS(100)), None);
        assert_eq!(early.hear("open notepad", MS(399)), None);
        assert_eq!(
            early.hear("open notepad", MS(400)).as_deref(),
            Some("notepad")
        );
        assert_eq!(early.hear("open notepad", MS(800)), None, "it starts once");
        assert_eq!(early.hear("open notepad and type", MS(900)), None);
        assert_eq!(
            early.finish("open notepad and type hello"),
            Early::Kept("notepad".into())
        );
    }

    #[test]
    fn new_words_restart_the_settle_time() {
        let mut early = start(MS(300));
        assert_eq!(early.hear("open notepad", MS(0)), None);
        assert_eq!(early.hear("open notepad plus", MS(200)), None);
        assert_eq!(early.hear("open notepad", MS(400)), None);
        assert_eq!(early.hear("open notepad", MS(699)), None);
        assert_eq!(
            early.hear("open notepad", MS(700)).as_deref(),
            Some("notepad")
        );
    }

    #[test]
    fn risky_or_typing_words_never_start_early_however_long_they_settle() {
        for words in [
            "type hello",
            "click send",
            "open the terminal",
            "install notepad",
        ] {
            let mut early = start(MS(300));
            for at in (0..5_000).step_by(15) {
                assert_eq!(early.hear(words, MS(at)), None, "{words:?}");
            }
            assert_eq!(early.finish(words), Early::None);
        }
    }

    #[test]
    fn a_spoken_correction_after_a_clause_break_drops_the_early_step() {
        let cases = [
            ("open excel", "open word", Early::Dropped("excel".into())),
            (
                "open excel",
                "open excel no word",
                Early::Dropped("excel".into()),
            ),
            ("open excel", "type hello", Early::Dropped("excel".into())),
            ("open excel", "", Early::Dropped("excel".into())),
            (
                "open excel",
                "open excel and type hello",
                Early::Kept("excel".into()),
            ),
            ("open excel", "Launch Excel.", Early::Kept("excel".into())),
            // A correction after a clause break, with or without punctuation, drops it.
            (
                "open excel",
                "open excel and actually wait open word instead",
                Early::Dropped("excel".into()),
            ),
            (
                "open notepad",
                "open notepad, no, open paint",
                Early::Dropped("notepad".into()),
            ),
            (
                "open excel",
                "Open Excel. Actually, wait: open Word instead.",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel then no open word",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel and sorry I mean word",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel and scratch that",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel, never mind",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel and don't type anything",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel and don\u{2019}t save",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel or rather word",
                Early::Dropped("excel".into()),
            ),
            (
                "open excel",
                "open excel and open word",
                Early::Kept("excel".into()),
            ),
        ];
        for (partial, last, expected) in cases {
            let started = early_open(partial).expect(partial);
            let mut early = start(MS(300));
            early.hear(partial, MS(0));
            assert_eq!(
                early.hear(partial, MS(300)).as_deref(),
                Some(started.as_str())
            );
            assert_eq!(early.finish(last), expected, "{last:?}");
        }
    }

    #[test]
    fn an_answer_or_a_preview_starts_nothing_early() {
        let cases = [
            (false, false, true),
            (true, false, false),
            (false, true, false),
            (true, true, false),
        ];
        for (answers_a_question, preview, watches) in cases {
            let request = Request {
                answers_a_question,
                preview,
            };
            assert_eq!(
                EarlyStart::for_request(request, MS(300)).is_some(),
                watches,
                "{request:?}"
            );
        }
        // Spoken preview phrasing never reads as an early open either.
        for words in [
            "show me first then open notepad",
            "show me what you would do open notepad",
            "preview first open notepad",
        ] {
            assert_eq!(early_open(words), None, "{words:?}");
        }
    }

    #[test]
    fn the_early_open_is_one_open_and_a_called_off_launch_starts_nothing() {
        let programs = [("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())];
        let mut desktop = FixtureDesktop::new(programs.clone());
        let window = open(&mut desktop, "notepad", MS(500)).expect("a window");
        assert_eq!(desktop.windows, [window]);
        assert!(desktop.pressed.is_empty());

        let gate = Arc::new(LaunchGate::default());
        let mut desktop = FixtureDesktop::new(programs);
        desktop.gate = Some(gate.clone());
        assert!(!gate.call_off(), "nothing had started");
        assert_eq!(open(&mut desktop, "notepad", MS(500)), None);
        assert!(
            desktop.windows.is_empty(),
            "the called-off launch opened nothing"
        );
        assert_eq!(
            desktop.execute(&DesktopAction::Open {
                app: AppSpec::Name("notepad".into()),
                timeout: MS(500),
            }),
            Err(DesktopError::CalledOff)
        );
    }

    /// A desktop that waits for `release` before it even tries to start the program,
    /// so a test can call the launch off while it is certainly pending, and reports on
    /// `done` once it has run.
    struct Held {
        release: mpsc::Receiver<()>,
        done: mpsc::Sender<()>,
        desktop: Arc<Mutex<FixtureDesktop>>,
    }

    impl DesktopExecutor for Held {
        fn is_simulated(&self) -> bool {
            true
        }

        fn execute(
            &mut self,
            action: &DesktopAction,
        ) -> Result<DesktopReport, crate::actions::desktop::DesktopError> {
            let _ = self.release.recv();
            let result = self.desktop.lock().unwrap().execute(action);
            let _ = self.done.send(());
            result
        }
    }

    #[test]
    fn stop_cancels_a_pending_early_launch() {
        let programs = [("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())];
        let gate = Arc::new(LaunchGate::default());
        let mut fixture = FixtureDesktop::new(programs);
        fixture.gate = Some(gate.clone());
        let desktop = Arc::new(Mutex::new(fixture));
        let (release, held) = mpsc::channel();
        let (done, _ran) = mpsc::channel();
        let mut early = EarlyOpen::start(
            Held {
                release: held,
                done,
                desktop: desktop.clone(),
            },
            gate.clone(),
            "notepad".into(),
            MS(500),
        );
        assert_eq!(early.call_off(), None, "nothing had started");
        release.send(()).unwrap();
        assert_eq!(early.wait(), None, "the called-off launch opened nothing");
        assert!(
            desktop.lock().unwrap().windows.is_empty(),
            "no window opened"
        );

        // The same for a final transcript that changed: the tray drops the early
        // open, and dropping it calls the launch off.
        let gate = Arc::new(LaunchGate::default());
        let mut fixture =
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
        fixture.gate = Some(gate.clone());
        let desktop = Arc::new(Mutex::new(fixture));
        let (release, held) = mpsc::channel();
        let (done, ran) = mpsc::channel();
        let early = EarlyOpen::start(
            Held {
                release: held,
                done,
                desktop: desktop.clone(),
            },
            gate.clone(),
            "notepad".into(),
            MS(500),
        );
        let mut start = start(MS(300));
        start.hear("open notepad", MS(0));
        assert_eq!(
            start.hear("open notepad", MS(300)).as_deref(),
            Some("notepad")
        );
        assert_eq!(
            start.finish("open notepad, no, open paint"),
            Early::Dropped("notepad".into())
        );
        drop(early);
        assert!(!gate.start(), "a dropped early open can no longer start");
        release.send(()).unwrap();
        ran.recv_timeout(MS(1_000)).expect("the launch ended");
        assert!(
            desktop.lock().unwrap().windows.is_empty(),
            "no window opened"
        );
    }

    #[test]
    fn stop_after_an_early_open_reports_the_open() {
        let programs = [("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())];
        let gate = Arc::new(LaunchGate::default());
        let mut fixture = FixtureDesktop::new(programs);
        fixture.gate = Some(gate.clone());
        let mut early = EarlyOpen::start(fixture, gate, "notepad".into(), MS(500));
        assert!(early.wait().is_some(), "the app opened");
        let opened = early.call_off();
        assert_eq!(opened, Some("notepad"));
        let said = stopped(opened);
        assert!(said.contains("notepad"), "{said}");
        assert!(!said.contains("Nothing was run"), "{said}");
    }

    /// A desktop shared with the test, so it can see what the early thread opened.
    #[derive(Clone)]
    struct Shared(Arc<Mutex<FixtureDesktop>>);

    impl DesktopExecutor for Shared {
        fn is_simulated(&self) -> bool {
            true
        }

        fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
            self.0.lock().unwrap().execute(action)
        }
    }

    #[test]
    fn a_changed_final_transcript_leaves_the_opened_app_alone() {
        let programs = [
            ("notepad.exe".to_owned(), "Untitled - Notepad".to_owned()),
            ("paint.exe".to_owned(), "Untitled - Paint".to_owned()),
        ];
        let gate = Arc::new(LaunchGate::default());
        let mut fixture = FixtureDesktop::new(programs);
        fixture.gate = Some(gate.clone());
        let desktop = Arc::new(Mutex::new(fixture));
        let mut early = EarlyOpen::start(Shared(desktop.clone()), gate, "notepad".into(), MS(500));
        assert!(early.wait().is_some(), "the early app opened");

        let mut start = start(MS(300));
        start.hear("open notepad", MS(0));
        assert_eq!(
            start.hear("open notepad", MS(300)).as_deref(),
            Some("notepad")
        );
        // The user corrected it after a clause break, so the early open is dropped.
        assert_eq!(
            start.finish("open notepad, no, open paint"),
            Early::Dropped("notepad".into())
        );
        // The tray calls the launch off; an app that already opened stays open.
        assert_eq!(early.call_off(), Some("notepad"));
        drop(early);
        let windows = desktop.lock().unwrap().windows.clone();
        assert_eq!(windows.len(), 1, "the opened app stays open");
        assert_eq!(windows[0].process, "notepad.exe");

        // Nothing more runs on it: the corrected request opens Paint instead. The
        // one-shot gate belonged to the early launch, so it is gone now.
        desktop.lock().unwrap().gate = None;
        let opened = open(&mut Shared(desktop.clone()), "paint", MS(500)).expect("paint");
        assert_eq!(opened.process, "paint.exe");
        let windows = desktop.lock().unwrap().windows.clone();
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().any(|window| window.process == "notepad.exe"));
    }

    #[test]
    fn partial_words_never_reach_the_activity_log() {
        // The early path has no log sink: it returns only an app name to open and,
        // for Stop, a sentence naming that app. The activity log lives in the tray
        // binary and receives only the final instruction. Feed the secret through
        // the words and check every value the feature can emit.
        const SECRET: &str = "SECRET-7731";
        let mut said = vec![stopped(None)];
        for words in [
            "type SECRET-7731",
            "open SECRET-7731",
            "click SECRET-7731",
            "open notepad and type SECRET-7731",
        ] {
            let mut start = start(MS(300));
            for at in (0..2_000).step_by(15) {
                if let Some(app) = start.hear(words, MS(at)) {
                    said.push(app.clone());
                    said.push(stopped(Some(&app)));
                }
            }
            match start.finish(words) {
                Early::None => {}
                Early::Kept(app) | Early::Dropped(app) => {
                    said.push(app.clone());
                    said.push(stopped(Some(&app)));
                }
            }
        }
        for value in said {
            assert!(!value.contains(SECRET), "{value}");
            assert!(!value.contains("7731"), "{value}");
        }
    }

    #[test]
    fn stop_says_which_app_had_opened() {
        assert_eq!(stopped(None), "Stopped. Nothing was run.");
        assert_eq!(
            stopped(Some("notepad")),
            "Stopped. Howl had already opened notepad; nothing else ran."
        );
    }

    #[test]
    fn nothing_started_early_means_nothing_to_keep_or_drop() {
        let mut early = start(MS(300));
        early.hear("open notepad", MS(0));
        assert_eq!(early.hear("open notepad", MS(299)), None);
        assert_eq!(early.finish("open notepad"), Early::None);
    }
}
