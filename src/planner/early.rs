//! Safe steps that may start while the user is still talking.
//!
//! While a streaming transcript arrives, the only step that may start before the
//! final words is the one a normal open or switch would start without asking: a
//! launch of an app, or a switch to the one running window the words name. It is
//! resolved exactly as the final instruction resolves it, so the early step can
//! never be a second, laxer way to launch something. Typing, clicking and anything
//! that asks wait for the final transcript. The final words decide whether the
//! early step stands; the early step is never the result.

use std::{
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    actions::{
        desktop::{
            CalledOff, DesktopAction, DesktopExecutor, DesktopReport, LaunchGate, WindowInfo,
            WindowSelector,
        },
        open::{self, Opening, Target},
    },
    core::contract::StepOutcome,
};

use super::safety::launch_impact;

/// How long the words so far must stay the same before an early step starts.
/// Vosk's partial transcripts change a word at a time, often 300 ms or more
/// apart mid-sentence, and the last word of a short command such as "Open
/// Notepad" appears only about 100 ms before the speech ends. So the settle
/// time guards against a word still being heard, and the normal open's own
/// rules, not the settle time, decide what may start.
pub const SETTLE: Duration = Duration::from_millis(150);

/// How long Stop waits for a launch or switch that is already in flight to settle
/// before saying it may still happen.
pub const IN_FLIGHT: Duration = Duration::from_secs(2);

const OPEN_VERBS: &[&[&str]] = &[&["open"], &["launch"], &["start"], &["switch", "to"]];
/// Verbs that only switch to a running window, never launch a closed app.
const SWITCH_ONLY_VERBS: &[&[&str]] = &[&["switch", "to"]];
const ARTICLES: &[&str] = &["the", "a", "an", "my"];
const CLAUSE_BREAKS: &[&str] = &["and", "then"];
/// Words that take back or change what was just said. Words so far and final words
/// that hold any of them start nothing and drop an early step, because the user may
/// be correcting it ("open Excel and actually wait, open Word instead").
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
    "meant",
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

/// What the final words make of an early step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Early {
    /// Nothing started early.
    None,
    /// The final words open the same app first, so the early step stands.
    Kept(String),
    /// The final words differ, so the final plan runs without the early step.
    Dropped(String),
}

/// The one step that may start before the final words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Launch the app the words name, as the normal open resolved it.
    Launch { name: String, opening: Opening },
    /// Bring the one running window the words name to the front.
    Switch { name: String, window: WindowInfo },
}

impl Step {
    /// The app as the user named it, for what Howl says it did.
    pub fn name(&self) -> &str {
        match self {
            Self::Launch { name, .. } | Self::Switch { name, .. } => name,
        }
    }
}

/// The app an instruction opens first, and whether it only asked to switch, when the
/// first clause is only an open or switch verb and a name. Anything unclear is `None`.
fn named_app(words: &str) -> Option<(String, bool)> {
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
    let switch_only = SWITCH_ONLY_VERBS.contains(verb);
    Some((rest.join(" "), switch_only))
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

/// The early step for `name`, resolved as a normal open resolves it: `opening` is
/// what [`open::resolve`] gave, and `protected` is the PC's check for a program only
/// an administrator could have put in place. Only a launch of an app, or a switch to
/// the one running window, that the normal path would run without asking passes.
/// `switch_only` is set when the words asked only to switch, so a closed app is not
/// launched.
pub fn early_step(
    name: &str,
    switch_only: bool,
    opening: Option<&Opening>,
    protected: &dyn Fn(&str) -> bool,
) -> Option<Step> {
    match opening? {
        Opening::Switch(window) => Some(Step::Switch {
            name: name.to_owned(),
            window: window.clone(),
        }),
        opening @ Opening::Launch { .. } => {
            // A folder, a file, a link or a mail draft is left to the final words.
            if switch_only || !matches!(open::target(name), Target::App(_)) {
                return None;
            }
            if launch_impact(name, opening, protected).needs_approval() {
                return None;
            }
            Some(Step::Launch {
                name: name.to_owned(),
                opening: opening.clone(),
            })
        }
    }
}

/// Watches the words so far and says when an early step may start.
#[derive(Debug)]
pub struct EarlyStart {
    settle: Duration,
    /// The words so far and when they last changed.
    heard: Option<(String, Duration)>,
    /// The settled words already resolved, so the PC is read once per phrase.
    tried: Option<String>,
    started: Option<Step>,
}

impl EarlyStart {
    /// Watches the words of `request`, or `None` when its words may start nothing
    /// early: an answer to a question waits for the final words, and so does
    /// everything in preview, which runs nothing until the user picks Go.
    pub fn for_request(request: Request, settle: Duration) -> Option<Self> {
        (!request.answers_a_question && !request.preview).then_some(Self {
            settle,
            heard: None,
            tried: None,
            started: None,
        })
    }

    /// The words so far, read at `now` on a monotonic clock. Call it whenever the
    /// recognizer is polled, changed or not. `resolve` gives the early step for a
    /// name and whether the words only asked to switch. Returns the step to start
    /// once, when the words have stayed the same for the settle time.
    pub fn hear(
        &mut self,
        words: &str,
        now: Duration,
        resolve: &dyn Fn(&str, bool) -> Option<Step>,
    ) -> Option<Step> {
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
        if self.tried.as_deref() == Some(words.as_str()) {
            return None;
        }
        self.tried = Some(words.clone());
        // A partial that already takes something back names nothing to start.
        if takes_back(words) {
            return None;
        }
        let (name, switch_only) = named_app(words)?;
        self.started = (resolve)(&name, switch_only);
        self.started.clone()
    }

    /// The final words decide whether the early step stands: only when they open the
    /// same app first and take nothing back anywhere, however they are punctuated.
    pub fn finish(self, final_words: &str) -> Early {
        let Some(started) = self.started else {
            return Early::None;
        };
        let name = started.name().to_owned();
        let kept = named_app(final_words).is_some_and(|(final_name, _)| final_name == name)
            && !takes_back(final_words);
        if kept {
            Early::Kept(name)
        } else {
            Early::Dropped(name)
        }
    }
}

/// Carries out the one early step through `desktop`, waiting up to `timeout` for its
/// window. Nothing else is dispatched before the final words.
pub fn open(
    desktop: &mut dyn DesktopExecutor,
    step: &Step,
    timeout: Duration,
) -> Option<WindowInfo> {
    let action = match step {
        Step::Launch {
            opening: Opening::Launch { app, .. },
            ..
        } => DesktopAction::Open {
            app: app.clone(),
            timeout,
        },
        Step::Switch { window, .. } => {
            DesktopAction::SwitchTo(WindowSelector::Window(window.window))
        }
        Step::Launch { .. } => return None,
    };
    match desktop.execute(&action) {
        Ok(DesktopReport::Opened(report)) => report.window.map(|(window, _)| window),
        Ok(DesktopReport::Switched(report)) => report.activated().then_some(report.window),
        _ => None,
    }
}

/// An early step opening on its own thread while listening goes on, with a gate that
/// calls the launch off until its program starts. Dropping it unused calls the launch
/// off, so a correction, Stop or a failed capture never lets a stale app start later.
#[derive(Debug)]
pub struct EarlyOpen {
    step: Step,
    gate: Arc<LaunchGate>,
    worker: Option<JoinHandle<Option<WindowInfo>>>,
}

impl EarlyOpen {
    /// Starts `step` through `desktop` on a new thread. `gate` must be the one the
    /// desktop checks before it starts a program.
    pub fn start<D>(desktop: D, gate: Arc<LaunchGate>, step: Step, timeout: Duration) -> Self
    where
        D: DesktopExecutor + Send + 'static,
    {
        let run = step.clone();
        let worker = thread::spawn(move || {
            let mut desktop = desktop;
            open(&mut desktop, &run, timeout)
        });
        Self {
            step,
            gate,
            worker: Some(worker),
        }
    }

    /// The step this early start runs.
    pub fn step(&self) -> &Step {
        &self.step
    }

    /// Calls the early step off and says what it had done. A step already in flight
    /// is waited for, up to [`IN_FLIGHT`], so Stop never calls a starting app
    /// "nothing" and can report one that may still happen.
    pub fn call_off(&self) -> Found {
        let found = |started| match started {
            true => Found::Started(self.step.clone()),
            false => Found::Nothing,
        };
        match self.gate.call_off() {
            CalledOff::Started => found(true),
            CalledOff::NotStarted => found(false),
            CalledOff::InFlight => match self.gate.wait_settled(IN_FLIGHT) {
                Some(started) => found(started),
                None => Found::InFlight(self.step.clone()),
            },
        }
    }

    /// Whether the program had already started, without calling anything off.
    pub fn started(&self) -> bool {
        self.gate.started_yet()
    }

    /// Waits for the early step to end and returns the window it opened, if any.
    pub fn wait(&mut self) -> Option<WindowInfo> {
        self.worker.take()?.join().ok()?
    }
}

/// Settles the early step once the final words are known: a kept step is waited for,
/// anything else is called off, and the answer says what it had done so Stop can
/// report it even though the final words dropped it.
pub fn settle(kept: bool, open: &mut EarlyOpen) -> Found {
    if kept {
        open.wait();
    }
    open.call_off()
}

impl Drop for EarlyOpen {
    fn drop(&mut self) {
        self.gate.call_off();
    }
}

/// The early launch of the request with this id, shared with the thread that can stop
/// it, so Stop can call the pending launch off and say what really ran.
#[derive(Default)]
pub struct EarlyLaunches(Mutex<Option<(u64, Step, Arc<LaunchGate>)>>);

impl EarlyLaunches {
    /// Registers a launch for `id` before its thread starts, and says whether it may
    /// start. When the request was already stopped, the gate is called off at once, so
    /// a Stop that came before the registration still wins.
    pub fn register(
        &self,
        id: u64,
        step: &Step,
        stopped: &dyn Fn() -> bool,
    ) -> (Arc<LaunchGate>, bool) {
        let gate = Arc::new(LaunchGate::default());
        if let Ok(mut started) = self.0.lock() {
            *started = Some((id, step.clone(), gate.clone()));
        }
        let may_start = !stopped();
        if !may_start {
            gate.call_off();
        }
        (gate, may_start)
    }

    /// Calls off the early launch of request `id`, or an earlier one, and says what
    /// it found at once: the tray thread calls this, so it never waits. A launch in
    /// flight stays registered until it settles, for the worker's own answer.
    pub fn call_off(&self, id: u64) -> Found {
        let Ok(mut registered) = self.0.lock() else {
            return Found::Nothing;
        };
        let Some((started, step, gate)) = registered.take_if(|(started, _, _)| *started <= id)
        else {
            return Found::Nothing;
        };
        match gate.call_off() {
            CalledOff::Started => Found::Started(step),
            CalledOff::NotStarted => Found::Nothing,
            CalledOff::InFlight => {
                *registered = Some((started, step.clone(), gate));
                Found::InFlight(step)
            }
        }
    }

    /// Forgets the launch of request `id`, once the tray has shown its result.
    pub fn clear(&self, id: u64) {
        if let Ok(mut started) = self.0.lock() {
            started.take_if(|(started, _, _)| *started == id);
        }
    }
}

/// What Stop found an early step had done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// It had started: the app opened or the window switched.
    Started(Step),
    /// It was between its gate check and its result and did not settle in time, so
    /// it may still happen.
    InFlight(Step),
    /// Nothing ran.
    Nothing,
}

/// What Stop says for what an early step had done, so the result never claims that
/// nothing ran when an app opened, and never hides one that may still.
pub fn stop_detail(found: &Found) -> String {
    match found {
        Found::Started(step) => stopped(Some(step)),
        Found::InFlight(step) => may_still(step),
        Found::Nothing => stopped(None),
    }
}

/// The Stop result for a step that could not be called off and has not settled.
fn may_still(step: &Step) -> String {
    match step {
        Step::Launch { name, .. } => format!("Stopped. {name} may still open."),
        Step::Switch { name, .. } => format!("Stopped. {name} may still come to the front."),
    }
}

/// What Stop reports for a spoken request, given the step an early start had already
/// run, if any, so the result never claims that nothing ran when an app opened.
pub fn stopped(started: Option<&Step>) -> String {
    match started {
        Some(Step::Launch { name, .. }) => format!("Stopped. Opened {name}."),
        Some(Step::Switch { name, .. }) => format!("Stopped. Switched to {name}."),
        None => "Stopped. Nothing was run.".to_owned(),
    }
}

/// The Stop result to show when an early step had already run or may still and the
/// final step then stopped without doing anything else, so its own "nothing was
/// opened" is replaced by what really happened. `None` leaves the result as it is.
pub fn stop_result(
    outcome: Option<StepOutcome>,
    executed_any: bool,
    found: &Found,
) -> Option<String> {
    if outcome != Some(StepOutcome::Stopped) || executed_any {
        return None;
    }
    match found {
        Found::Started(step) => Some(stopped(Some(step))),
        Found::InFlight(step) => Some(may_still(step)),
        Found::Nothing => None,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use crate::actions::{
        desktop::{
            AppSpec, DesktopError, DesktopExecutor, DesktopReport, FixtureDesktop, LaunchGate,
            ShellWindow, WindowInfo, WindowRef, gate_passes,
        },
        open::{self, InstalledApp, KnownFolder, Places},
    };

    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn start(settle: Duration) -> EarlyStart {
        EarlyStart::for_request(Request::default(), settle).unwrap()
    }

    fn window(handle: usize, title: &str, process: &str) -> WindowInfo {
        WindowInfo {
            window: WindowRef {
                handle,
                process_id: handle as u32,
                thread_id: handle as u32 + 1,
            },
            title: title.into(),
            class: "Fixture".into(),
            process: process.into(),
            owner: None,
        }
    }

    /// A test PC: the open windows, and the spoken app names that have a program.
    #[derive(Default)]
    struct Pc {
        windows: Vec<WindowInfo>,
        programs: Vec<String>,
        folders: bool,
    }

    impl Places for Pc {
        fn windows(&self) -> Result<Vec<WindowInfo>, DesktopError> {
            Ok(self.windows.clone())
        }

        fn installed(&self) -> Vec<InstalledApp> {
            Vec::new()
        }

        fn known_folder(&self, _folder: KnownFolder) -> Option<std::path::PathBuf> {
            self.folders
                .then(|| std::path::PathBuf::from("/fixture/Downloads"))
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

    fn resolver(pc: &Pc) -> impl Fn(&str, bool) -> Option<Step> + '_ {
        // The fixture programs stand for installed programs in protected places.
        move |name, switch_only| {
            let opening = open::resolve(name, pc).ok();
            early_step(name, switch_only, opening.as_ref(), &|_| true)
        }
    }

    fn resolve(pc: &Pc, words: &str) -> Option<Step> {
        let (name, switch_only) = named_app(words)?;
        resolver(pc)(&name, switch_only)
    }

    #[test]
    fn only_open_switch_and_focus_start_early() {
        let pc = Pc {
            programs: ["notepad", "chrome", "excel", "terminal", "powershell"]
                .map(str::to_owned)
                .to_vec(),
            ..Pc::default()
        };
        let cases: &[(&str, Option<&str>)] = &[
            ("open notepad", Some("notepad")),
            ("Open Notepad.", Some("notepad")),
            ("please open notepad", Some("notepad")),
            ("open the notepad", Some("notepad")),
            ("launch excel", Some("excel")),
            // Switching to a closed app launches nothing.
            ("switch to chrome", None),
            ("open notepad and type hello", Some("notepad")),
            ("open notepad then click save", Some("notepad")),
            ("open notepad, type hello", Some("notepad")),
            // Every other action kind waits for the final words: type, click,
            // press, toggle, select, scroll, drag, point, inspect, and anything
            // that asks or changes data.
            ("", None),
            ("open", None),
            ("open the", None),
            ("type hello", None),
            ("click save", None),
            ("click send", None),
            ("press enter", None),
            ("toggle wifi", None),
            ("select the second option", None),
            ("scroll down", None),
            ("drag report to archive", None),
            ("click 100 200", None),
            ("inspect the screen", None),
            ("pay the invoice", None),
            ("delete notepad", None),
            ("install notepad", None),
            ("yes", None),
            ("what should i do", None),
            // Apps that ask first, or that are not known to be safe, wait too.
            ("open the terminal", None),
            ("open cmd", None),
            ("open powershell", None),
            ("open regedit", None),
            ("open setup", None),
            // A correction or unclear words in the clause make the app unknown.
            ("open notepad no word", None),
            ("don't open notepad", None),
            ("open note-pad", None),
            ("open [unk]", None),
            ("show me first then open notepad", None),
            ("preview first open notepad", None),
        ];
        for (words, app) in cases {
            assert_eq!(
                resolve(&pc, words).as_ref().map(Step::name),
                *app,
                "{words:?}"
            );
        }
    }

    #[test]
    fn early_open_of_an_unknown_program_waits_for_the_final_transcript() {
        // "notepad" resolves through App Paths to a downloaded installer.
        let installer = Opening::Launch {
            app: AppSpec::Path(std::path::PathBuf::from(
                "/fixture/Downloads/ExampleSetup.exe",
            )),
            runs: "/fixture/Downloads/ExampleSetup.exe".into(),
        };
        assert_eq!(
            early_step("notepad", false, Some(&installer), &|_| false),
            None,
            "an installer asks, so it waits"
        );
        // A user-writable ordinary program asks too, and waits.
        let ordinary = Opening::Launch {
            app: AppSpec::Path(std::path::PathBuf::from("/fixture/notepad.exe")),
            runs: "/fixture/notepad.exe".into(),
        };
        assert_eq!(
            early_step("notepad", false, Some(&ordinary), &|_| false),
            None,
            "a program anyone could have written waits"
        );
        // The same name in a protected place may start.
        assert!(early_step("notepad", false, Some(&ordinary), &|_| true).is_some());
        // An unknown program in a place only an administrator could have written asks.
        let unknown = Opening::Launch {
            app: AppSpec::Path(std::path::PathBuf::from("/fixture/toolbox.exe")),
            runs: "/fixture/toolbox.exe".into(),
        };
        assert_eq!(
            early_step("toolbox", false, Some(&unknown), &|_| true),
            None
        );
    }

    #[test]
    fn early_open_with_the_app_running_switches_instead_of_launching() {
        let running = window(4_100, "Untitled - Notepad", "notepad.exe");
        let pc = Pc {
            windows: vec![running.clone()],
            programs: ["notepad"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        let step = resolve(&pc, "open notepad").expect("a step");
        assert!(
            matches!(step, Step::Switch { .. }),
            "a running app is switched to: {step:?}"
        );
        let mut desktop =
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
        desktop.windows = vec![running];
        assert!(open(&mut desktop, &step, MS(500)).is_some());
        assert_eq!(desktop.windows.len(), 1, "no second instance was started");
    }

    #[test]
    fn early_switch_to_a_closed_app_launches_nothing() {
        let pc = Pc {
            programs: ["chrome"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        assert_eq!(resolve(&pc, "switch to chrome"), None);
        // Opening the same closed app may launch it.
        assert!(resolve(&pc, "open chrome").is_some());
    }

    #[test]
    fn open_downloads_never_starts_early() {
        let pc = Pc {
            folders: true,
            ..Pc::default()
        };
        assert_eq!(resolve(&pc, "open downloads"), None);
    }

    #[test]
    fn words_that_stay_the_same_for_the_settle_time_start_one_early_open() {
        let pc = Pc {
            programs: ["notepad"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        let resolve = resolver(&pc);
        let mut early = start(MS(300));
        assert_eq!(early.hear("open", MS(0), &resolve), None);
        assert_eq!(early.hear("open notepad", MS(100), &resolve), None);
        assert_eq!(early.hear("open notepad", MS(399), &resolve), None);
        assert_eq!(
            early.hear("open notepad", MS(400), &resolve),
            Some(Step::Launch {
                name: "notepad".into(),
                opening: open::resolve("notepad", &pc).unwrap(),
            })
        );
        assert_eq!(
            early.hear("open notepad", MS(800), &resolve),
            None,
            "it starts once"
        );
        assert_eq!(early.hear("open notepad and type", MS(900), &resolve), None);
        assert_eq!(
            early.finish("open notepad and type hello"),
            Early::Kept("notepad".into())
        );
    }

    #[test]
    fn new_words_restart_the_settle_time() {
        let pc = Pc {
            programs: ["notepad", "notepad plus"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        let resolve = resolver(&pc);
        let mut early = start(MS(300));
        assert_eq!(early.hear("open notepad", MS(0), &resolve), None);
        assert_eq!(early.hear("open notepad plus", MS(200), &resolve), None);
        assert_eq!(early.hear("open notepad", MS(400), &resolve), None);
        assert_eq!(early.hear("open notepad", MS(699), &resolve), None);
        assert!(early.hear("open notepad", MS(700), &resolve).is_some());
    }

    #[test]
    fn a_partial_that_already_takes_it_back_never_starts_early() {
        let pc = Pc {
            programs: ["notepad", "paint"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        for words in [
            "open notepad then no open paint",
            "open notepad and actually open paint",
        ] {
            let resolve = resolver(&pc);
            let mut early = start(MS(150));
            for at in (0..1_000).step_by(15) {
                assert_eq!(early.hear(words, MS(at), &resolve), None, "{words:?}");
            }
        }
    }

    #[test]
    fn risky_or_typing_words_never_start_early_however_long_they_settle() {
        let pc = Pc {
            programs: ["notepad"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        for words in [
            "type hello",
            "click send",
            "open the terminal",
            "install notepad",
        ] {
            let resolve = resolver(&pc);
            let mut early = start(MS(300));
            for at in (0..5_000).step_by(15) {
                assert_eq!(early.hear(words, MS(at), &resolve), None, "{words:?}");
            }
            assert_eq!(early.finish(words), Early::None);
        }
    }

    fn started_for(words: &str) -> EarlyStart {
        let pc = Pc {
            programs: ["notepad", "excel", "paint"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        let resolve = resolver(&pc);
        let mut early = start(MS(300));
        early.hear(words, MS(0), &resolve);
        assert!(early.hear(words, MS(300), &resolve).is_some(), "{words:?}");
        early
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
                "open excel then no open word",
                Early::Dropped("excel".into()),
            ),
        ];
        for (partial, last, expected) in cases {
            let early = started_for(partial);
            assert_eq!(early.finish(last), expected, "{last:?}");
        }
    }

    #[test]
    fn i_meant_drops_the_early_open() {
        let early = started_for("open notepad");
        assert_eq!(
            early.finish("open notepad and I meant paint"),
            Early::Dropped("notepad".into())
        );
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
    }

    #[test]
    fn the_early_step_is_one_open_or_switch() {
        let programs = [("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())];
        let mut desktop = FixtureDesktop::new(programs);
        let step = Step::Launch {
            name: "notepad".into(),
            opening: Opening::Launch {
                app: AppSpec::Name("notepad".into()),
                runs: "notepad.exe".into(),
            },
        };
        let window = open(&mut desktop, &step, MS(500)).expect("a window");
        assert_eq!(desktop.windows, [window]);
        assert!(desktop.pressed.is_empty());
    }

    /// A desktop shared with the test, so it can see what the early thread did.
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

        fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
            let _ = self.release.recv();
            let result = self.desktop.lock().unwrap().execute(action);
            let _ = self.done.send(());
            result
        }
    }

    /// A desktop that passes the gate and then waits for `permit`, so a test can
    /// stop while the launch or switch is in flight, as the native executor is
    /// inside `ShellExecuteExW` or the switch's activation poll. It reports on
    /// `passed` once the gate is in that state and settles the gate when released.
    struct InFlight {
        gate: Arc<LaunchGate>,
        passed: mpsc::Sender<()>,
        permit: mpsc::Receiver<()>,
        desktop: FixtureDesktop,
    }

    impl DesktopExecutor for InFlight {
        fn is_simulated(&self) -> bool {
            true
        }

        fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
            if !gate_passes(Some(&self.gate)) {
                return Err(DesktopError::CalledOff);
            }
            let _ = self.passed.send(());
            let _ = self.permit.recv();
            let result = self.desktop.execute(action);
            match &result {
                Ok(_) => self.gate.started(),
                Err(_) => self.gate.failed(),
            }
            result
        }
    }

    #[test]
    fn stop_during_an_in_flight_shell_launch_reports_it() {
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (gate, may_start) = launches.register(7, &step, &|| false);
        assert!(may_start);
        let (passed, in_flight) = mpsc::channel();
        let (permit, held) = mpsc::channel();
        let open = EarlyOpen::start(
            InFlight {
                gate: gate.clone(),
                passed,
                permit: held,
                desktop: FixtureDesktop::new([(
                    "notepad.exe".to_owned(),
                    "Untitled - Notepad".to_owned(),
                )]),
            },
            gate.clone(),
            step.clone(),
            MS(500),
        );
        in_flight
            .recv_timeout(MS(1_000))
            .expect("the shell launch is in flight");
        // Stop arrives while ShellExecuteExW is still running: the tray thread gets
        // an immediate, truthful answer and the launch stays registered.
        let found = launches.call_off(7);
        assert_eq!(found, Found::InFlight(step.clone()));
        assert_eq!(stop_detail(&found), "Stopped. notepad may still open.");
        permit.send(()).unwrap();
        for _ in 0..200 {
            if gate.started_yet() {
                break;
            }
            std::thread::sleep(MS(5));
        }
        assert_eq!(launches.call_off(7), Found::Started(step));
        drop(open);
    }

    #[test]
    fn stop_during_an_in_flight_switch_reports_it() {
        let running = window(4_100, "Untitled - Notepad", "notepad.exe");
        let launches = EarlyLaunches::default();
        let step = Step::Switch {
            name: "notepad".into(),
            window: running.clone(),
        };
        let (gate, may_start) = launches.register(8, &step, &|| false);
        assert!(may_start);
        let mut fixture = FixtureDesktop::new([]);
        fixture.windows = vec![running];
        let (passed, in_flight) = mpsc::channel();
        let (permit, held) = mpsc::channel();
        let open = EarlyOpen::start(
            InFlight {
                gate: gate.clone(),
                passed,
                permit: held,
                desktop: fixture,
            },
            gate,
            step.clone(),
            MS(500),
        );
        in_flight
            .recv_timeout(MS(1_000))
            .expect("the switch is in flight");
        let release = std::thread::spawn(move || {
            std::thread::sleep(MS(50));
            permit.send(()).unwrap();
        });
        // Stop arrives while the switch is still settling its foreground: the
        // worker waits for the answer instead of calling it "nothing".
        let found = open.call_off();
        assert_eq!(found, Found::Started(step));
        release.join().unwrap();
        drop(open);
    }

    #[test]
    fn stop_when_an_in_flight_launch_does_not_settle_says_it_may_still_open() {
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (gate, may_start) = launches.register(7, &step, &|| false);
        assert!(may_start);
        let (passed, in_flight) = mpsc::channel();
        let (permit, held) = mpsc::channel();
        let open = EarlyOpen::start(
            InFlight {
                gate: gate.clone(),
                passed,
                permit: held,
                desktop: FixtureDesktop::new([(
                    "notepad.exe".to_owned(),
                    "Untitled - Notepad".to_owned(),
                )]),
            },
            gate.clone(),
            step.clone(),
            MS(500),
        );
        in_flight
            .recv_timeout(MS(1_000))
            .expect("the shell launch is in flight");
        // Nothing settles within the wait, so Stop must not say nothing ran.
        let found = open.call_off();
        assert_eq!(found, Found::InFlight(step.clone()));
        assert_eq!(stop_detail(&found), "Stopped. notepad may still open.");
        // The launch is kept until it settles, so a later Stop can report it.
        permit.send(()).unwrap();
        for _ in 0..200 {
            if gate.started_yet() {
                break;
            }
            std::thread::sleep(MS(5));
        }
        assert_eq!(launches.call_off(7), Found::Started(step));
        drop(open);
    }

    /// Starts `step` on an early thread whose gate is held in flight until the
    /// returned sender releases it, so a test can stop while it is certainly in
    /// flight, as the reviewers' probes did.
    fn in_flight_open(
        launches: &EarlyLaunches,
        id: u64,
        step: Step,
        desktop: FixtureDesktop,
    ) -> (EarlyOpen, mpsc::Sender<()>) {
        let (gate, may_start) = launches.register(id, &step, &|| false);
        assert!(may_start);
        let (passed, entered) = mpsc::channel();
        let (permit, held) = mpsc::channel();
        let open = EarlyOpen::start(
            InFlight {
                gate: gate.clone(),
                passed,
                permit: held,
                desktop,
            },
            gate,
            step,
            MS(500),
        );
        entered
            .recv_timeout(MS(1_000))
            .expect("the early step is in flight");
        (open, permit)
    }

    #[test]
    fn esc_twice_after_release_during_an_in_flight_launch_reports_it() {
        // Esc twice sets the stop flag while the Shell launch is still in flight,
        // so the worker answers first: it must wait and say the app opened.
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (open, permit) = in_flight_open(
            &launches,
            7,
            step.clone(),
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]),
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(MS(50));
            permit.send(()).unwrap();
        });
        let found = open.call_off();
        assert_eq!(found, Found::Started(step));
        let said = stop_detail(&found);
        assert_eq!(said, "Stopped. Opened notepad.");
        assert!(!said.contains("Nothing"));
        release.join().unwrap();
        drop(open);
    }

    #[test]
    fn a_changed_final_during_an_in_flight_launch_still_reports_it() {
        // The final words changed ("open notepad" then "open paint") while the early
        // launch was in flight; Stop must still name what opened.
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (mut open, permit) = in_flight_open(
            &launches,
            7,
            step.clone(),
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]),
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(MS(50));
            permit.send(()).unwrap();
        });
        let found = settle(false, &mut open);
        assert_eq!(found, Found::Started(step));
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &found).as_deref(),
            Some("Stopped. Opened notepad.")
        );
        release.join().unwrap();
        drop(open);
    }

    #[test]
    fn the_tray_stop_handler_returns_without_waiting() {
        // The tray thread calls this while handling the stop key: it must answer at
        // once, leaving the wait to the worker.
        let launches = EarlyLaunches::default();
        let (gate, _) = launches.register(7, &launch_step("notepad"), &|| false);
        assert!(gate.start(), "the launch is in flight");
        let start = std::time::Instant::now();
        let _ = launches.call_off(7);
        assert!(start.elapsed() < MS(500), "the tray thread does not wait");
        gate.started();
    }

    fn launch_step(name: &str) -> Step {
        Step::Launch {
            name: name.into(),
            opening: Opening::Launch {
                app: AppSpec::Name(name.into()),
                runs: format!("{name}.exe"),
            },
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
            launch_step("notepad"),
            MS(500),
        );
        assert_eq!(early.call_off(), Found::Nothing, "nothing had started");
        release.send(()).unwrap();
        assert_eq!(early.wait(), None, "the called-off launch opened nothing");
        assert!(
            desktop.lock().unwrap().windows.is_empty(),
            "no window opened"
        );
    }

    #[test]
    fn stop_before_the_launch_registers_still_cancels_it() {
        let launches = EarlyLaunches::default();
        let stopped = AtomicBool::new(true);
        let (gate, may_start) = launches.register(7, &launch_step("notepad"), &|| {
            stopped.load(Ordering::Relaxed)
        });
        assert!(!may_start, "a stopped request starts nothing");
        assert!(
            !gate.start(),
            "the gate registered after Stop is already called off"
        );
    }

    #[test]
    fn stop_after_release_cancels_a_pending_early_launch() {
        let launches = EarlyLaunches::default();
        let stopped = AtomicBool::new(false);
        let (gate, may_start) = launches.register(7, &launch_step("notepad"), &|| {
            stopped.load(Ordering::Relaxed)
        });
        assert!(may_start);
        // Stop comes after the key release, in the Working state.
        stopped.store(true, Ordering::Relaxed);
        assert_eq!(
            launches.call_off(7),
            Found::Nothing,
            "the launch had not started"
        );
        assert!(!gate.start(), "a called-off launch never starts");
    }

    /// A desktop that reports on `done` once an action has finished, so a test can
    /// look at the gate right after the action without joining the early thread.
    struct Signalled {
        desktop: FixtureDesktop,
        done: mpsc::Sender<()>,
    }

    impl DesktopExecutor for Signalled {
        fn is_simulated(&self) -> bool {
            true
        }

        fn execute(&mut self, action: &DesktopAction) -> Result<DesktopReport, DesktopError> {
            let result = self.desktop.execute(action);
            let _ = self.done.send(());
            result
        }
    }

    /// A Start-menu launch, as the early rule emits for a packaged app.
    fn shell_step(name: &str) -> Step {
        Step::Launch {
            name: name.into(),
            opening: Opening::Launch {
                app: AppSpec::Shell {
                    target: format!(r"shell:AppsFolder\{name}"),
                    window: ShellWindow::Program(name.into()),
                },
                runs: format!("{name}.exe"),
            },
        }
    }

    #[test]
    fn stop_while_speaking_after_an_early_shell_open_reports_it() {
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (gate, may_start) = launches.register(7, &step, &|| false);
        assert!(may_start);
        let mut fixture =
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
        fixture.gate = Some(gate.clone());
        let (done, ran) = mpsc::channel();
        let open = EarlyOpen::start(
            Signalled {
                desktop: fixture,
                done,
            },
            gate,
            step,
            MS(500),
        );
        ran.recv_timeout(MS(1_000)).expect("the shell launch ran");
        // Listening Stop never joins the worker; the shared gate must already know.
        let found = launches.call_off(7);
        assert_eq!(found, Found::Started(shell_step("notepad")));
        let said = stop_detail(&found);
        assert_eq!(said, "Stopped. Opened notepad.");
        assert!(!said.contains("Nothing was run"));
        drop(open);
    }

    #[test]
    fn stop_after_an_early_switch_reports_it() {
        let running = window(4_100, "Untitled - Notepad", "notepad.exe");
        let launches = EarlyLaunches::default();
        let step = Step::Switch {
            name: "notepad".into(),
            window: running.clone(),
        };
        let (gate, may_start) = launches.register(8, &step, &|| false);
        assert!(may_start);
        let mut fixture = FixtureDesktop::new([]);
        fixture.windows = vec![running];
        fixture.gate = Some(gate.clone());
        let (done, ran) = mpsc::channel();
        let open = EarlyOpen::start(
            Signalled {
                desktop: fixture,
                done,
            },
            gate,
            step,
            MS(500),
        );
        ran.recv_timeout(MS(1_000)).expect("the switch ran");
        assert_eq!(
            launches.call_off(8),
            Found::Started(Step::Switch {
                name: "notepad".into(),
                window: window(4_100, "Untitled - Notepad", "notepad.exe"),
            }),
            "a completed switch is reported"
        );
        drop(open);
    }

    #[test]
    fn stop_after_release_cancels_a_pending_shell_launch() {
        let launches = EarlyLaunches::default();
        let step = shell_step("notepad");
        let (gate, may_start) = launches.register(9, &step, &|| false);
        assert!(may_start);
        let mut fixture =
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
        fixture.gate = Some(gate.clone());
        let desktop = Arc::new(Mutex::new(fixture));
        let (release, held) = mpsc::channel();
        let (done, _ran) = mpsc::channel();
        let mut open = EarlyOpen::start(
            Held {
                release: held,
                done,
                desktop: desktop.clone(),
            },
            gate,
            step,
            MS(500),
        );
        assert_eq!(launches.call_off(9), Found::Nothing, "nothing had started");
        release.send(()).unwrap();
        assert_eq!(
            open.wait(),
            None,
            "the called-off shell launch opened nothing"
        );
        assert!(
            desktop.lock().unwrap().windows.is_empty(),
            "no window opened"
        );
    }

    #[test]
    fn stop_after_a_changed_final_still_reports_the_early_open() {
        let gate = Arc::new(LaunchGate::default());
        let mut fixture =
            FixtureDesktop::new([("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())]);
        fixture.gate = Some(gate.clone());
        let mut open = EarlyOpen::start(fixture, gate, launch_step("notepad"), MS(500));
        for _ in 0..200 {
            if open.started() {
                break;
            }
            std::thread::sleep(MS(5));
        }
        assert!(open.started(), "the early app opened");
        // The final words changed ("open notepad" then "open paint"), so the early
        // open is dropped; Stop must still count it.
        let found = settle(false, &mut open);
        assert_eq!(found, Found::Started(launch_step("notepad")));
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &found).as_deref(),
            Some("Stopped. Opened notepad.")
        );
        drop(open);
    }

    #[test]
    fn the_true_stop_result_survives_the_worker_finishing_first() {
        let launches = EarlyLaunches::default();
        let (gate, may_start) = launches.register(7, &launch_step("notepad"), &|| false);
        assert!(may_start);
        assert!(gate.start());
        gate.started();
        // The worker finishes the request and posts its result without clearing the
        // record, but the tray has not handled it yet; Stop still finds what ran.
        assert_eq!(launches.call_off(7), Found::Started(launch_step("notepad")));
        // Once the tray has shown the result, the record is gone.
        launches.clear(7);
        assert_eq!(launches.call_off(7), Found::Nothing);
    }

    #[test]
    fn stop_after_an_early_open_reports_the_open() {
        let programs = [("notepad.exe".to_owned(), "Untitled - Notepad".to_owned())];
        let gate = Arc::new(LaunchGate::default());
        let mut fixture = FixtureDesktop::new(programs);
        fixture.gate = Some(gate.clone());
        let mut early = EarlyOpen::start(fixture, gate, launch_step("notepad"), MS(500));
        assert!(early.wait().is_some(), "the app opened");
        assert!(early.started());
        let said = stopped(Some(early.step()));
        assert_eq!(said, "Stopped. Opened notepad.");
    }

    #[test]
    fn a_failed_early_launch_is_not_reported_as_opened() {
        let gate = LaunchGate::default();
        assert!(gate.start(), "the program is allowed to try");
        gate.failed();
        assert_eq!(
            gate.call_off(),
            CalledOff::NotStarted,
            "a failed spawn counts as nothing opened"
        );
        assert_eq!(stopped(None), "Stopped. Nothing was run.");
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
        let mut early = EarlyOpen::start(
            Shared(desktop.clone()),
            gate,
            launch_step("notepad"),
            MS(500),
        );
        assert!(early.wait().is_some(), "the early app opened");

        let early_words = started_for("open notepad");
        assert_eq!(
            early_words.finish("open notepad, no, open paint"),
            Early::Dropped("notepad".into())
        );
        // The tray calls the launch off; an app that already opened stays open.
        assert_eq!(early.call_off(), Found::Started(launch_step("notepad")));
        drop(early);
        let windows = desktop.lock().unwrap().windows.clone();
        assert_eq!(windows.len(), 1, "the opened app stays open");
        assert_eq!(windows[0].process, "notepad.exe");

        // Nothing more runs on it: the corrected request opens Paint instead. The
        // one-shot gate belonged to the early launch, so it is gone now.
        desktop.lock().unwrap().gate = None;
        let step = Step::Launch {
            name: "paint".into(),
            opening: Opening::Launch {
                app: AppSpec::Name("paint".into()),
                runs: "paint.exe".into(),
            },
        };
        assert!(open(&mut Shared(desktop.clone()), &step, MS(500)).is_some());
        let windows = desktop.lock().unwrap().windows.clone();
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().any(|window| window.process == "notepad.exe"));
    }

    #[test]
    fn partial_words_never_reach_the_activity_log() {
        // The early path has no log sink: it returns only a step and, for Stop, a
        // sentence naming that step's app. The activity log lives in the tray binary
        // and receives only the final instruction. Feed the secret through the words
        // and check every value the feature can emit.
        const SECRET: &str = "SECRET-7731";
        let pc = Pc {
            programs: ["notepad"].map(str::to_owned).to_vec(),
            ..Pc::default()
        };
        let resolve = resolver(&pc);
        let mut said = vec![stopped(None)];
        for words in [
            "type SECRET-7731",
            "open SECRET-7731",
            "click SECRET-7731",
            "open notepad and type SECRET-7731",
        ] {
            let mut early = start(MS(300));
            for at in (0..2_000).step_by(15) {
                if let Some(step) = early.hear(words, MS(at), &resolve) {
                    said.push(stopped(Some(&step)));
                }
            }
            match early.finish(words) {
                Early::None => {}
                Early::Kept(app) | Early::Dropped(app) => said.push(app),
            }
        }
        for value in said {
            assert!(!value.contains(SECRET), "{value}");
            assert!(!value.contains("7731"), "{value}");
        }
    }

    #[test]
    fn stop_after_release_reports_the_early_open() {
        let switched = Step::Switch {
            name: "notepad".into(),
            window: window(4_100, "Untitled - Notepad", "notepad.exe"),
        };
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &Found::Started(switched)).as_deref(),
            Some("Stopped. Switched to notepad.")
        );
        let launched = launch_step("notepad");
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &Found::Started(launched)).as_deref(),
            Some("Stopped. Opened notepad.")
        );
    }

    #[test]
    fn stop_result_names_the_open_only_when_nothing_else_ran() {
        let found = Found::Started(launch_step("notepad"));
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &found).as_deref(),
            Some("Stopped. Opened notepad.")
        );
        assert_eq!(stop_result(Some(StepOutcome::Stopped), true, &found), None);
        assert_eq!(
            stop_result(Some(StepOutcome::Unmatched), false, &found),
            None
        );
        assert_eq!(
            stop_result(Some(StepOutcome::Stopped), false, &Found::Nothing),
            None
        );
        assert_eq!(
            stop_result(
                Some(StepOutcome::Stopped),
                false,
                &Found::InFlight(launch_step("notepad"))
            )
            .as_deref(),
            Some("Stopped. notepad may still open.")
        );
    }

    #[test]
    fn nothing_started_early_means_nothing_to_keep_or_drop() {
        let resolve = |_: &str, _: bool| None;
        let mut early = start(MS(300));
        early.hear("open notepad", MS(0), &resolve);
        assert_eq!(early.hear("open notepad", MS(299), &resolve), None);
        assert_eq!(early.finish("open notepad"), Early::None);
    }
}
