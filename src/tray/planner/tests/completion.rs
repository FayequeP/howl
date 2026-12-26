use super::*;
use std::{collections::VecDeque, path::PathBuf};

const FILE: &str = r#""do":"click","name":"File""#;
const SAVE_AS: &str = r#""do":"click","name":"Save As...""#;
const SAVE: &str = r#""do":"click","name":"Save""#;
const CANCEL: &str = r#""do":"click","name":"Cancel""#;
const CLOSE: &str = r#""do":"click","name":"Close""#;
const EXIT: &str = r#""do":"click","name":"Exit""#;
const BOLD: &str = r#""do":"click","name":"Bold""#;

const BUDGET: &str = r"C:\plans\budget.txt";
const RECIPE: &str = r"C:\plans\recipe.txt";
const SAVE_REQUEST: &str = r"save this to C:\plans\budget.txt";
const SAVE_CORRECTION: &str = "no, use Save As";
const SENTENCE: &str = "Use Save As... rather than Save when saving to a new file.";
const LONG_SAVE_AS: &str =
    "Save a Copy As With Every Single Extra Word Added To Cut This Label Off";

fn name(text: &str) -> String {
    format!(
        r#""do":"type","name":"File name:","text":{}"#,
        serde_json::json!(text)
    )
}

fn note(text: &str) -> String {
    format!(
        r#""do":"type","name":"Text editor","text":{}"#,
        serde_json::json!(text)
    )
}

fn tags(text: &str) -> String {
    format!(
        r#""do":"type","name":"Tags:","text":{}"#,
        serde_json::json!(text)
    )
}

fn click(label: &str) -> String {
    format!(r#""do":"click","name":{}"#, serde_json::json!(label))
}

/// File, Save As, the name and Save.
fn save_as(path: &str) -> Vec<String> {
    vec![FILE.into(), SAVE_AS.into(), name(path), SAVE.into()]
}

fn then(mut acts: Vec<String>, more: &[&str]) -> Vec<String> {
    acts.extend(more.iter().map(|act| (*act).to_owned()));
    acts
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum At {
    #[default]
    Note,
    Menu,
    SaveAs,
    Question,
    Gone,
}

/// What Save in the Save As dialog does.
#[derive(Clone, Copy, Default, PartialEq)]
enum Disk {
    /// The file the box names is written, a bare name into C:\plans.
    #[default]
    Writes,
    /// The dialog closes and no file is new or changed: an older file keeps its name.
    Unchanged,
    /// The file is there already, so the app asks whether to replace it.
    Exists,
}

/// What Close and Exit do.
#[derive(Clone, Copy, Default, PartialEq)]
enum Closes {
    #[default]
    AtOnce,
    /// The window goes only after it was looked at this many times more.
    Later(u32),
    /// The app asks about unsaved changes first.
    Asks,
    Never,
}

/// A small editor. It has the windows, dialogs and files of a real one, and a click on it
/// is seen to respond whatever came of it, except a close, which nothing answers.
#[derive(Default)]
struct Editor {
    at: At,
    disk: Disk,
    closes: Closes,
    held: String,
    /// At Save, the file-name box is changed to this before the file is written.
    renames_on_save: Option<&'static str>,
    /// A bare name is saved in another folder after the first file is written.
    moves: bool,
    /// Save in the menu opens the Save As dialog too.
    save_opens_dialog: bool,
    /// Save As also writes a sibling with -1 before .txt.
    writes_extra_file: bool,
    /// The menu's Save As entry has a label too long for a suggestion.
    long_save_as: bool,
    /// Saving ticks this, as pressing Stop while the click is being carried out.
    stop_when_saved: Option<Rc<Cell<bool>>>,
    version: u64,
    responded: Option<UiEvent>,
    opened: Option<&'static str>,
    saved: Option<(PathBuf, String)>,
    written: Vec<String>,
    acts: Vec<String>,
}

impl Editor {
    fn rows(&self) -> &'static [(Role, &'static str)] {
        const NOTE: [(Role, &str); 4] = [
            (Role::Document, "Text editor"),
            (Role::Other, "File"),
            (Role::Button, "Bold"),
            (Role::Button, "Close"),
        ];
        const MENU: [(Role, &str); 7] = [
            NOTE[0],
            NOTE[1],
            NOTE[2],
            NOTE[3],
            (Role::Other, "Save"),
            (Role::Other, "Save As..."),
            (Role::Other, "Exit"),
        ];
        const MENU_LONG: [(Role, &str); 7] = [
            NOTE[0],
            NOTE[1],
            NOTE[2],
            NOTE[3],
            (Role::Other, "Save"),
            (Role::Other, LONG_SAVE_AS),
            (Role::Other, "Exit"),
        ];
        match self.at {
            At::Note => &NOTE,
            At::Menu if self.long_save_as => &MENU_LONG,
            At::Menu => &MENU,
            At::SaveAs => &[
                (Role::Edit, "File name:"),
                (Role::Edit, "Tags:"),
                (Role::Button, "Save"),
                (Role::Button, "Cancel"),
                (Role::Button, "Up one level"),
            ],
            At::Question => &[(Role::Button, "Yes"), (Role::Button, "No")],
            At::Gone => &[],
        }
    }

    fn name_of(&self, element: ElementRef) -> &'static str {
        self.rows()[element.id as usize - 1].1
    }

    fn open(&mut self, at: At, title: &'static str) {
        (self.at, self.opened) = (at, Some(title));
    }
}

impl UiReader for Editor {
    fn snapshot(&mut self) -> Snapshot {
        self.version += 1;
        let version = self.version;
        let rows = self.rows().iter().enumerate();
        Snapshot {
            version,
            quality: TreeQuality::Usable,
            elements: rows
                .map(|(at, (role, name))| Element {
                    reference: ElementRef {
                        snapshot: version,
                        id: at as u64 + 1,
                    },
                    role: *role,
                    name: (*name).into(),
                })
                .collect(),
        }
    }

    fn value(&mut self, element: ElementRef) -> Option<String> {
        self.is_save_file_name(element).then(|| self.held.clone())
    }

    fn is_save_file_name(&mut self, element: ElementRef) -> bool {
        self.name_of(element) == "File name:"
    }

    fn focus_is_password(&mut self) -> Option<bool> {
        Some(false)
    }
}

impl UiEvents for Editor {
    fn discard_pending(&mut self) {
        (self.responded, self.saved) = (None, None);
    }

    fn next_event(&mut self, _: Duration) -> Option<UiEvent> {
        self.responded.take()
    }
}

impl Scope for Editor {
    fn execute(&mut self, action: &UiAction, _: Route) -> Result<Receipt, ActionError> {
        let name = self.name_of(action.target);
        let (verb, kind) = match &action.operation {
            Operation::SetValue(text) => {
                if name == "File name:" {
                    self.held.clone_from(text);
                }
                ("type into", ChangeKind::ValueChanged)
            }
            _ => ("click", ChangeKind::Invoked),
        };
        self.acts.push(format!("{verb} {name}"));
        let expected = UiEvent {
            source: action.target,
            kind,
        };
        self.responded = Some(expected);
        match (self.at, name) {
            (At::Note, "File") => self.at = At::Menu,
            (At::Menu, "Save") if self.save_opens_dialog => self.open(At::SaveAs, "Save As"),
            (At::Menu, "Save") => self.at = At::Note,
            (At::Menu, "Save As..." | LONG_SAVE_AS) => self.open(At::SaveAs, "Save As"),
            (At::SaveAs, "Cancel") => self.at = At::Note,
            (At::SaveAs, "Save") if self.disk == Disk::Exists => {
                self.open(At::Question, "Confirm Save As");
            }
            (At::SaveAs, "Save") => {
                if let Some(renamed) = self.renames_on_save.take() {
                    self.held = renamed.into();
                }
                self.at = At::Note;
                let path = match self.held.contains('\\') {
                    true => self.held.clone(),
                    false if self.moves && !self.written.is_empty() => {
                        format!(r"C:\other\{}", self.held)
                    }
                    false => format!(r"C:\plans\{}", self.held),
                };
                if self.disk == Disk::Writes {
                    self.written.push(path.clone());
                    if self.writes_extra_file {
                        let sibling = path.strip_suffix(".txt").unwrap_or(&path);
                        self.written.push(format!("{sibling}-1.txt"));
                    }
                    self.saved = Some((path.into(), self.held.clone()));
                }
                if let Some(stop) = &self.stop_when_saved {
                    stop.set(true);
                }
            }
            (At::Question, "No") => self.at = At::SaveAs,
            (At::Question, "Yes") => self.at = At::Note,
            (_, "Close" | "Exit") => {
                self.responded = None;
                match self.closes {
                    Closes::AtOnce => self.at = At::Gone,
                    Closes::Asks => self.open(At::Question, "Editor"),
                    Closes::Later(_) | Closes::Never => {}
                }
            }
            _ => {}
        }
        Ok(Receipt { expected })
    }

    fn title(&mut self) -> Option<String> {
        Some("Plans - Editor".into())
    }

    fn window_id(&mut self) -> Option<u64> {
        Some(match self.at {
            At::SaveAs => 2,
            At::Question => 3,
            At::Note | At::Menu | At::Gone => 1,
        })
    }

    fn opens_menu(&mut self, element: &Element) -> bool {
        element.name == "File"
    }

    fn follow_dialog(&mut self) -> Option<String> {
        self.opened.take().map(str::to_owned)
    }

    fn saved_file(&mut self, _stopped: &dyn Fn() -> bool) -> Option<(PathBuf, String)> {
        self.saved.take()
    }

    fn window_gone(&mut self, window: u64) -> bool {
        if let Closes::Later(looks) = &mut self.closes
            && self.acts.last().is_some_and(|act| act == "click Close")
        {
            match looks {
                0 => self.at = At::Gone,
                _ => *looks -= 1,
            }
        }
        window == 1 && self.at == At::Gone
    }
}

impl Desk for Editor {
    fn scope(&mut self) -> &mut dyn Scope {
        self
    }

    fn opening(&mut self, _: &str) -> Result<Opening, String> {
        Err("nothing opens here".into())
    }

    fn open(&mut self, _: &str, _: &Opening) -> Result<(bool, Option<WindowView>), Unopened> {
        Err(Unopened::Refused("nothing opens here".into()))
    }

    fn switch(&mut self, _: &str) -> Result<(bool, String), String> {
        Err("no other window is open".into())
    }

    fn protected(&self, _: &str) -> bool {
        false
    }

    fn windows(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn window_in_front(&self) -> bool {
        true
    }

    fn scope_window(&mut self) -> Option<(WindowView, usize)> {
        let view = WindowView {
            title: "Plans - Editor".into(),
            class: "Editor".into(),
            process: "Editor.exe".into(),
        };
        (self.at != At::Gone).then_some((view, 1))
    }

    fn press(&mut self, chord: &Chord) -> Result<bool, PressRefused> {
        self.acts.push(format!("press {chord}"));
        Ok(true)
    }

    fn identity(&mut self, element: ElementRef) -> Option<Vec<i32>> {
        let name = self.name_of(element);
        let window = self.window_id()? as i32;
        Some(
            [window]
                .into_iter()
                .chain(name.bytes().map(i32::from))
                .collect(),
        )
    }

    fn is_password(&mut self, _: ElementRef) -> Option<bool> {
        Some(false)
    }

    fn focused_is_password(&mut self) -> Option<bool> {
        Some(false)
    }
}

/// Proposes one action a reply, each its own step, then cancels what did not finish and
/// says done.
struct Planner {
    acts: VecDeque<String>,
    asks: VecDeque<String>,
    prompts: Vec<String>,
    say: Box<dyn Fn(&str) -> String>,
}

impl Model for Planner {
    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.prompts.push(prompt.user.clone());
        let steps = prompt.user.lines().filter_map(|line| {
            let (step, state) = line.strip_prefix("step ")?.split_once(' ')?;
            ["failed", "unverified", "queued"]
                .iter()
                .any(|held| state.starts_with(held))
                .then(|| format!("{{\"cancel\":{step}}}\n"))
        });
        let cancelled: String = steps.collect();
        let (step, act) = prompt
            .user
            .rsplit_once("Next ids: step ")
            .and_then(|(_, ids)| ids.trim().split_once(", act "))
            .expect("the prompt gives the next ids");
        let reply = if let Some(what) = self.acts.pop_front() {
            format!("{cancelled}{{\"act\":{act},\"step\":{step},{what}}}\n")
        } else if let Some(question) = self.asks.pop_front() {
            format!("{cancelled}{}\n", serde_json::json!({"ask": question}))
        } else {
            let done = (self.say)(&prompt.user);
            format!("{cancelled}{}\n", serde_json::json!({"done": done}))
        };
        Box::new(std::iter::once(Ok(reply)))
    }
}

struct Ran {
    ended: Ended,
    editor: Editor,
    prompts: Vec<String>,
    questions: Vec<Question>,
    previews: Vec<String>,
    logged: Vec<Entry>,
    remembered: Option<String>,
}

impl Ran {
    fn done(&self) -> bool {
        self.ended.result.outcome == StepOutcome::Completed(Verification::Verified)
    }

    fn not_confirmed(&self) -> bool {
        self.ended.result.outcome == StepOutcome::Completed(Verification::Unknown)
    }

    fn message(&self) -> &str {
        &self.ended.result.message
    }
}

/// Shows each outline and pushes the user's corrections at their outline numbers.
struct LinePresenter<'a> {
    previews: &'a mut Vec<String>,
    logged: &'a RefCell<Vec<Entry>>,
    shown: &'a Cell<usize>,
    corrections: Vec<(usize, CorrectionLine, String)>,
}

impl Presenter for LinePresenter<'_> {
    fn waits(&self) -> u64 {
        0
    }

    fn needs_screen(
        &mut self,
        _planned: &Planned<'_>,
        _window: Option<&str>,
        _typed: &Typed,
    ) -> Proceed {
        Proceed::Act
    }

    fn stopped(&self) -> bool {
        false
    }

    fn paused(&self) -> bool {
        false
    }

    fn about_to_act(&mut self, preview: &Preview) -> Proceed {
        self.previews.push(preview.text.clone());
        self.shown.set(self.shown.get() + 1);
        let now = self.shown.get();
        for (at, line, text) in &self.corrections {
            if *at == now {
                line.push(text);
            }
        }
        Proceed::Act
    }

    fn step_done(&mut self, clause: &str, report: &Report, typed: &Typed) {
        self.logged
            .borrow_mut()
            .push(Entry::step_after(clause, report, typed));
    }

    fn step_done_naming(&mut self, clause: &str, report: &Report, control: &str) {
        self.logged.borrow_mut().push(Entry {
            instruction: clause.to_owned(),
            control: control.to_owned(),
            ..Entry::step(clause, report)
        });
    }
}

/// How [`observe`] runs a planned task: the user's corrections and answers, whether they
/// press Stop while an action is carried out, and the model's closing line.
struct RunOptions {
    corrections: Vec<(usize, String)>,
    asks: VecDeque<String>,
    yes: bool,
    stop: Rc<Cell<bool>>,
    say: Box<dyn Fn(&str) -> String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            corrections: Vec::new(),
            asks: VecDeque::new(),
            yes: false,
            stop: Rc::new(Cell::new(false)),
            say: Box::new(|_| "All finished.".to_owned()),
        }
    }
}

impl RunOptions {
    fn new() -> Self {
        Self::default()
    }

    fn correcting(corrections: &[(usize, &str)]) -> Self {
        Self {
            corrections: corrections
                .iter()
                .map(|(at, text)| (*at, (*text).to_owned()))
                .collect(),
            yes: true,
            ..Self::default()
        }
    }

    fn asking(mut self, question: &str) -> Self {
        self.asks.push_back(question.to_owned());
        self
    }

    fn answer(mut self, yes: bool) -> Self {
        self.yes = yes;
        self
    }

    fn stopping(mut self, stop: Rc<Cell<bool>>) -> Self {
        self.stop = stop;
        self
    }

    fn saying(mut self, say: impl Fn(&str) -> String + 'static) -> Self {
        self.say = Box::new(say);
        self
    }
}

/// Runs `planned` on `editor`. The user says `correction` at outline number `.0`, and `yes`
/// answers every question.
fn play(
    planned: PlanTask,
    editor: Editor,
    acts: Vec<String>,
    correction: Option<(usize, &str)>,
    yes: bool,
) -> Ran {
    let mut planned = planned;
    let options = RunOptions {
        corrections: correction
            .map(|(at, text)| vec![(at, text.to_owned())])
            .unwrap_or_default(),
        yes,
        ..RunOptions::default()
    };
    observe(&mut planned, editor, acts, options)
}

/// As [`play`], with the model saying `say` when it has no action left, for the prompt it got.
fn play_saying(
    planned: PlanTask,
    editor: Editor,
    acts: Vec<String>,
    yes: bool,
    say: impl Fn(&str) -> String + 'static,
) -> Ran {
    let mut planned = planned;
    let options = RunOptions::new().answer(yes).saying(say);
    observe(&mut planned, editor, acts, options)
}

fn play_with(
    planned: PlanTask,
    editor: Editor,
    acts: Vec<String>,
    corrections: &[(usize, String)],
    yes: bool,
    say: impl Fn(&str) -> String + 'static,
) -> Ran {
    let mut planned = planned;
    let mut options = RunOptions::new().answer(yes).saying(say);
    options.corrections = corrections.to_vec();
    observe(&mut planned, editor, acts, options)
}

/// Runs one whole task through the tray planner's `run`.
fn observe(
    planned: &mut PlanTask,
    mut editor: Editor,
    acts: Vec<String>,
    options: RunOptions,
) -> Ran {
    let RunOptions {
        corrections,
        asks,
        yes,
        stop,
        say,
    } = options;
    let line = CorrectionLine::default();
    let mut planner = Planner {
        acts: acts.into(),
        asks,
        prompts: Vec::new(),
        say,
    };
    let corrections = corrections
        .iter()
        .map(|(at, text)| (*at, line.clone(), text.clone()))
        .collect();
    let (mut previews, mut questions) = (Vec::new(), Vec::new());
    let (logged, shown) = (RefCell::default(), Cell::new(0));
    let ended = run(
        planned,
        &mut planner,
        &mut editor,
        People {
            presenter: &mut LinePresenter {
                previews: &mut previews,
                logged: &logged,
                shown: &shown,
                corrections,
            },
            ask: &mut |question: &Question| {
                questions.push(question.clone());
                Some(match yes {
                    true => Answer::Approved,
                    false => Answer::Declined,
                })
            },
            log: &|entry| logged.borrow_mut().push(entry),
            stopped: &|| stop.get(),
            model_on: &|| true,
        },
        &mut line.clone(),
        &line,
        &SystemClock::default(),
        Duration::from_millis(50),
    );
    let remembered = remembered(planned, &ended.result);
    Ran {
        ended,
        editor,
        prompts: planner.prompts,
        questions,
        previews,
        logged: logged.into_inner(),
        remembered,
    }
}

fn asked(request: &str, acts: Vec<String>) -> Ran {
    play(task(request), Editor::default(), acts, None, false)
}

fn on(editor: Editor, request: &str, acts: Vec<String>) -> Ran {
    play(task(request), editor, acts, None, false)
}

#[test]
fn a_save_that_wrote_the_file_asked_for_ends_done() {
    for request in [
        r"save this to C:\plans\budget.txt",
        r"Save this note to C:\plans\budget.txt.",
        r#"please save it as "C:\plans\budget.txt""#,
        r"can you save the document as c:\PLANS\Budget.txt now",
    ] {
        let ran = asked(request, save_as(BUDGET));
        assert!(ran.done(), "{request}: {}", ran.message());
        assert_eq!(ran.message(), "Done: Howl saw the file saved.");
        assert!(ran.questions.is_empty(), "{request}");
    }
    let bare = asked("save this as budget.txt", save_as("budget.txt"));
    assert!(bare.done(), "{}", bare.message());
    assert_eq!(bare.message(), "Done: Howl saw the file saved.");
}

#[test]
fn the_model_is_told_that_the_file_was_saved() {
    let ran = asked(r"save this to C:\plans\budget.txt", save_as(BUDGET));
    let last = ran.prompts.last().unwrap();
    assert!(
        last.contains(r#"step 4 done (saved "budget.txt")"#),
        "{last}"
    );
    assert!(!last.contains("result not checked"), "{last}");
    assert!(!last.contains("played"), "{last}");
    assert!(last.contains("say done"), "{last}");
}

#[test]
fn a_close_the_user_ordered_ends_done_once_the_window_is_gone() {
    for (request, acts) in [
        ("close it", vec![CLOSE.to_owned()]),
        ("please close Editor", vec![CLOSE.to_owned()]),
        ("exit", vec![FILE.to_owned(), EXIT.to_owned()]),
    ] {
        let ran = asked(request, acts);
        assert!(ran.done(), "{request}: {}", ran.message());
        let last = ran.prompts.last().unwrap();
        assert!(last.contains("done (the window closed)"), "{last}");
    }
    let request = r"save this to C:\plans\budget.txt and close Editor";
    let ran = asked(request, then(save_as(BUDGET), &[CLOSE]));
    assert!(ran.done(), "{}", ran.message());
}

#[test]
fn a_window_that_takes_a_moment_to_go_still_counts() {
    let editor = Editor {
        closes: Closes::Later(2),
        ..Editor::default()
    };
    let planned = watching("close it", Duration::from_secs(5));
    let ran = play(planned, editor, vec![CLOSE.into()], None, false);
    assert!(ran.done(), "{}", ran.message());
}

#[test]
fn a_save_without_a_written_file_is_not_confirmed() {
    let request = r"save this to C:\plans\budget.txt";
    let unchanged = Editor {
        disk: Disk::Unchanged,
        ..Editor::default()
    };
    let old = on(unchanged, request, save_as(BUDGET));
    assert!(old.not_confirmed(), "{}", old.message());

    let cancelled = vec![FILE.into(), SAVE_AS.into(), name(BUDGET), CANCEL.into()];
    let cancelled = asked(request, cancelled);
    assert!(cancelled.not_confirmed(), "{}", cancelled.message());

    let in_place = asked("save my changes", vec![FILE.into(), SAVE.into()]);
    assert!(in_place.not_confirmed(), "{}", in_place.message());
}

#[test]
fn a_file_that_exists_is_not_confirmed_whatever_the_user_answers() {
    for (answer, yes) in [("Yes", true), ("No", true), ("Yes", false)] {
        let editor = Editor {
            disk: Disk::Exists,
            ..Editor::default()
        };
        let click = format!(r#""do":"click","name":"{answer}""#);
        let acts = then(save_as(BUDGET), &[&click]);
        let request = task(r"save this to C:\plans\budget.txt");
        let ran = play(request, editor, acts, None, yes);
        assert!(!ran.done(), "{answer} {yes}: {}", ran.message());
    }
}

#[test]
fn a_file_the_user_did_not_name_is_not_confirmed() {
    for (request, typed) in [
        (r"save this to C:\plans\budget.txt", RECIPE),
        (r"save this to C:\plans\budget.txt", r"C:\old\budget.txt"),
        ("save this as budget.txt", "recipe.txt"),
        ("save this as budget.txt", r"C:\old\budget.txt"),
        ("save my changes", BUDGET),
    ] {
        // Approved where Howl asks, twice proposed where it sends the first one back.
        let acts = vec![
            FILE.into(),
            SAVE_AS.into(),
            name(typed),
            name(typed),
            SAVE.into(),
        ];
        let ran = play(task(request), Editor::default(), acts, None, true);
        assert_eq!(ran.editor.written.len(), 1, "{request} {typed}");
        assert!(ran.not_confirmed(), "{request} {typed}: {}", ran.message());
    }
}

#[test]
fn a_request_for_more_than_the_save_or_the_close_is_not_confirmed() {
    for request in [
        r"save this to C:\plans\budget.txt and email Sam",
        r"save this to C:\plans\budget.txt, then print it",
        r"save this to C:\plans\budget.txt. Tell Sam",
        r"make it bold and save this to C:\plans\budget.txt",
        r"save this to C:\plans\budget.txt twice",
        r"save this to C:\plans\budget.txt and C:\plans\recipe.txt",
        r"save this to C:\plans\budget.txt if it is not empty",
        r"don't save this to C:\plans\budget.txt",
        r"did you save this to C:\plans\budget.txt?",
        r"save this to C:\plans\budget.txt and close it",
        r"save the first line to C:\plans\budget.txt",
    ] {
        let ran = play(
            task(request),
            Editor::default(),
            save_as(BUDGET),
            None,
            true,
        );
        assert!(!ran.done(), "{request}: {}", ran.message());
    }
    for request in [
        "save and close",
        "save it and close it",
        "close it and open Sheets",
    ] {
        let acts = vec![FILE.into(), SAVE.into(), CLOSE.into(), CLOSE.into()];
        let ran = play(task(request), Editor::default(), acts, None, true);
        assert!(!ran.done(), "{request}: {}", ran.message());
    }
}

#[test]
fn the_ending_says_what_was_proven_and_what_was_not() {
    let request = r"save this to C:\plans\budget.txt and email Sam";
    let ran = play(
        task(request),
        Editor::default(),
        save_as(BUDGET),
        None,
        true,
    );
    assert_eq!(
        ran.message(),
        "Not confirmed: Howl saw the click in step 4 save a file, not whether that is all you asked for. The model says: All finished."
    );
}

#[test]
fn anything_else_the_task_did_is_not_confirmed() {
    let request = r"save this to C:\plans\budget.txt";
    let before = |act: &str| {
        let mut acts = save_as(BUDGET);
        acts.insert(0, act.into());
        acts
    };
    let up = r#""do":"click","name":"Up one level""#;
    let in_dialog = vec![
        FILE.into(),
        SAVE_AS.into(),
        up.into(),
        name(BUDGET),
        SAVE.into(),
    ];
    for (what, acts) in [
        ("bold before", before(BOLD)),
        ("bold after", then(save_as(BUDGET), &[BOLD])),
        ("note typed over before", before(&note("Milk"))),
        (
            "note typed over after",
            then(save_as(BUDGET), &[&note("Milk")]),
        ),
        ("menu opened after", then(save_as(BUDGET), &[FILE])),
        ("another folder shown", in_dialog),
        (
            "a second file",
            then(
                save_as(BUDGET),
                &[FILE, SAVE_AS, &name(RECIPE), &name(RECIPE), SAVE],
            ),
        ),
        (
            "a second save that was cancelled",
            then(save_as(BUDGET), &[FILE, SAVE_AS, CANCEL]),
        ),
    ] {
        let ran = play(task(request), Editor::default(), acts, None, true);
        assert!(ran.not_confirmed(), "{what}: {}", ran.message());
    }
}

#[test]
fn a_close_that_left_the_window_open_is_not_done() {
    for closes in [Closes::Asks, Closes::Never] {
        let editor = Editor {
            closes,
            ..Editor::default()
        };
        let ran = on(editor, "close it", vec![CLOSE.into()]);
        assert!(!ran.done(), "{}", ran.message());
        let last = ran.prompts.last().unwrap();
        assert!(!last.contains("the window closed"), "{last}");
    }
}

#[test]
fn a_window_the_user_closed_is_not_howls_result() {
    let gone = Editor {
        at: At::Gone,
        ..Editor::default()
    };
    let ran = on(gone, "close it", vec![CLOSE.into()]);
    assert!(ran.editor.acts.is_empty());
    assert!(!ran.done(), "{}", ran.message());
}

#[test]
fn saying_done_without_doing_anything_does_not_save_or_close() {
    for request in [r"save this to C:\plans\budget.txt", "close it"] {
        let ran = asked(request, Vec::new());
        assert!(ran.editor.acts.is_empty());
        assert!(ran.not_confirmed(), "{request}: {}", ran.message());
    }
}

#[test]
fn saying_done_without_doing_anything_does_not_cover_an_oddly_spaced_order() {
    for gap in ["\t", "\u{a0}", "  "] {
        for request in [
            format!("close{gap}it"),
            format!("save{gap}this to C:\\plans\\budget.txt"),
            format!("save this{gap}to C:\\plans\\budget.txt"),
        ] {
            let ran = asked(&request, Vec::new());
            assert!(ran.editor.acts.is_empty(), "{request:?}");
            assert!(ran.not_confirmed(), "{request:?}: {}", ran.message());
        }
    }
    for request in ["close it", r"save this to C:\plans\budget.txt"] {
        let ran = asked(request, Vec::new());
        assert!(ran.editor.acts.is_empty(), "{request:?}");
        assert!(ran.not_confirmed(), "{request:?}: {}", ran.message());
    }
}

#[test]
fn a_close_the_user_only_agreed_to_is_not_done() {
    let request = "I'd like this window closed when you can";
    let ran = play(
        task(request),
        Editor::default(),
        vec![CLOSE.into()],
        None,
        true,
    );
    assert_eq!(ran.questions.len(), 1);
    assert_eq!(ran.editor.at, At::Gone);
    assert!(ran.not_confirmed(), "{}", ran.message());

    // Exit may close more than the window they spoke of.
    let exit = vec![FILE.into(), EXIT.into()];
    let ran = play(task("close it"), Editor::default(), exit, None, true);
    assert_eq!(ran.editor.at, At::Gone);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_correction_counts_only_once_its_own_file_is_saved() {
    let request = r"save this to C:\plans\budget.txt";
    let corrected = r"no, save it to C:\plans\recipe.txt";
    let both = then(save_as(BUDGET), &[FILE, SAVE_AS, &name(RECIPE), SAVE]);
    // At the outline of Bold, which the correction keeps from being sent.
    let mut after_save = save_as(BUDGET);
    after_save.push(BOLD.into());
    let unsaved = after_save.clone();
    after_save.extend(save_as(RECIPE));
    let mut before_save = both.clone();
    before_save.drain(1..4);
    for (what, said, at, acts, done) in [
        ("corrected first", corrected, 1, before_save, true),
        (
            "saved, corrected, saved",
            corrected,
            5,
            after_save.clone(),
            true,
        ),
        (
            "saved, corrected, not saved",
            corrected,
            5,
            unsaved.clone(),
            false,
        ),
        (
            "saved, then more asked",
            "also email it to Sam",
            5,
            unsaved.clone(),
            false,
        ),
        (
            "saved, then the same asked again",
            request,
            5,
            unsaved.clone(),
            false,
        ),
        ("saved, then a question", "did it save?", 5, unsaved, false),
        (
            "both asked, both saved",
            r"save it to C:\plans\recipe.txt",
            5,
            after_save,
            true,
        ),
        (
            "both asked, one saved",
            r"save it to C:\plans\recipe.txt",
            1,
            then(
                vec![FILE.into()],
                &save_as(RECIPE)
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            ),
            false,
        ),
    ] {
        let ran = play(
            task(request),
            Editor::default(),
            acts,
            Some((at, said)),
            true,
        );
        assert_eq!(
            ran.done(),
            done,
            "{what}: {} {:?}",
            ran.message(),
            ran.editor.acts
        );
    }
}

#[test]
fn a_task_that_finishes_howls_own_work_is_not_done_by_a_save() {
    let order = r"save this to C:\plans\budget.txt";
    let mut acts = save_as(BUDGET);
    acts.insert(0, FILE.into());
    for (said, acts) in [(None, save_as(BUDGET)), (Some((1, order)), acts)] {
        let mut planned = task("");
        let howls = "Finish this saved task: save it";
        planned.task = Task::resume(howls, Impact::Routine, Limits::default());
        let ran = play(planned, Editor::default(), acts, said, true);
        assert_eq!(ran.editor.written, [BUDGET]);
        assert!(ran.not_confirmed(), "{}", ran.message());
    }
}

#[test]
fn a_save_with_two_spaces_in_its_name_matches_only_that_file() {
    let two = r"C:\plans\a  b.txt";
    let one = r"C:\plans\a b.txt";
    let mut wrong = save_as(one);
    wrong.insert(3, name(one));
    for request in [
        r#"save this to "C:\plans\a  b.txt""#,
        r"save this to C:\plans\a  b.txt",
    ] {
        let ran = play(task(request), Editor::default(), wrong.clone(), None, true);
        assert_eq!(ran.editor.written, [one]);
        assert!(ran.not_confirmed(), "{request}: {}", ran.message());
    }

    let request = r#"save this to "C:\plans\a  b.txt""#;
    let right = asked(request, save_as(two));
    assert_eq!(right.editor.written, [two]);
    assert!(right.not_confirmed(), "{}", right.message());
}

#[test]
fn typing_the_name_only_in_tags_is_not_a_save() {
    let editor = Editor {
        held: r"C:\old\budget.txt".into(),
        ..Editor::default()
    };
    let acts = vec![FILE.into(), SAVE_AS.into(), tags("budget.txt"), SAVE.into()];
    let ran = play(task("save this as budget.txt"), editor, acts, None, true);
    assert_eq!(ran.editor.written, [r"C:\old\budget.txt"]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn typing_the_same_name_in_both_boxes_is_not_a_save() {
    let acts = vec![
        FILE.into(),
        SAVE_AS.into(),
        name("budget.txt"),
        tags("budget.txt"),
        SAVE.into(),
    ];
    let ran = play(
        task("save this as budget.txt"),
        Editor::default(),
        acts,
        None,
        true,
    );
    assert_eq!(ran.editor.written, [r"C:\plans\budget.txt"]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn typing_other_text_in_tags_is_not_a_save() {
    let editor = Editor {
        held: "budget.txt".into(),
        ..Editor::default()
    };
    let acts = vec![FILE.into(), SAVE_AS.into(), tags("secret"), SAVE.into()];
    let ran = play(task("save this as budget.txt"), editor, acts, None, true);
    assert_eq!(ran.editor.written, [r"C:\plans\budget.txt"]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_name_box_changed_just_before_save_is_not_the_ordered_name() {
    let editor = Editor {
        renames_on_save: Some(r"C:\outer\budget.txt"),
        ..Editor::default()
    };
    let ran = play(
        task("save this as budget.txt"),
        editor,
        save_as("budget.txt"),
        None,
        true,
    );
    assert_eq!(ran.editor.written, [r"C:\outer\budget.txt"]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_prefilled_name_is_not_told_to_the_model_or_kept_in_the_ending() {
    const NAME: &str = "Q2";
    let editor = Editor {
        held: NAME.into(),
        ..Editor::default()
    };
    let acts = vec![FILE.into(), SAVE_AS.into(), tags("FY27 q2"), SAVE.into()];
    let say = move |prompt: &str| {
        if prompt.contains(NAME) {
            format!("Saved {NAME}")
        } else {
            "All finished.".to_owned()
        }
    };
    let ran = play_with(task("save the note"), editor, acts, &[], true, say);
    assert_eq!(ran.editor.written, [format!(r"C:\plans\{NAME}")]);
    assert!(ran.not_confirmed(), "{}", ran.message());
    assert!(
        ran.prompts.iter().all(|prompt| !prompt.contains(NAME)),
        "{:?}",
        ran.prompts.last()
    );
    assert!(
        ran.prompts.last().unwrap().contains("saved a file"),
        "{:?}",
        ran.prompts.last()
    );
    for text in [
        ran.message().to_owned(),
        ran.ended.pill.clone().unwrap_or_default(),
        ran.ended.ending.clone(),
        ran.ended.answer.clone().unwrap_or_default(),
    ] {
        assert!(!text.contains(NAME), "{text}");
    }
    let bare = asked("save this as budget.txt", save_as("budget.txt"));
    assert!(bare.done(), "{}", bare.message());
}

#[test]
fn a_close_order_with_ambiguous_spaces_inside_a_quoted_name_asks_at_once() {
    for gap in ["\t", "\u{a0}", " "] {
        let request = format!("save this to \"C:\\plans\\a{gap}as{gap}b.txt\" and close");
        let ran = play(
            task(&request),
            Editor::default(),
            vec![CLOSE.into()],
            None,
            false,
        );
        assert_eq!(ran.questions.len(), 1, "{request:?}: {}", ran.message());
        assert!(
            ran.editor.acts.is_empty(),
            "{request:?}: {:?}",
            ran.editor.acts
        );
        assert_eq!(ran.editor.at, At::Note, "{request:?}");
    }
}

#[test]
fn close_it_still_closes_without_a_question() {
    let ran = asked("close it", vec![CLOSE.into()]);
    assert!(ran.questions.is_empty());
    assert_eq!(ran.editor.at, At::Gone);
    assert!(ran.done(), "{}", ran.message());
}

#[test]
fn an_oddly_spaced_close_order_keeps_main_permission_and_withholds_done() {
    for gap in ["\t", "\u{a0}", "  "] {
        let request = format!("close{gap}it");
        let ran = asked(&request, vec![CLOSE.into()]);
        assert!(
            ran.questions.is_empty(),
            "{request:?}: matching main, this closes without a question: {}",
            ran.message()
        );
        assert_eq!(ran.editor.at, At::Gone, "{request:?}");
        assert!(ran.not_confirmed(), "{request:?}: {}", ran.message());
    }
}

#[test]
fn a_prefilled_matching_name_is_not_a_save_without_typing_in_the_box() {
    let click = || vec![FILE.into(), SAVE_AS.into(), SAVE.into()];
    for (request, held, written) in [
        (
            "save this as budget.txt",
            "budget.txt",
            r"C:\plans\budget.txt",
        ),
        (r"save this to C:\plans\budget.txt", BUDGET, BUDGET),
    ] {
        let editor = Editor {
            held: held.into(),
            ..Editor::default()
        };
        let ran = play(task(request), editor, click(), None, true);
        assert_eq!(ran.editor.written, [written], "{request}");
        assert!(ran.not_confirmed(), "{request}: {}", ran.message());
    }

    let editor = Editor {
        held: "budget.txt".into(),
        ..Editor::default()
    };
    let acts = vec![FILE.into(), SAVE_AS.into(), tags("budget.txt"), SAVE.into()];
    let ran = play(task("save this as budget.txt"), editor, acts, None, true);
    assert_eq!(ran.editor.written, [r"C:\plans\budget.txt"]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_prefilled_path_in_another_folder_is_not_a_bare_name_save() {
    let editor = Editor {
        held: r"C:\old\budget.txt".into(),
        ..Editor::default()
    };
    let click = vec![FILE.into(), SAVE_AS.into(), SAVE.into()];
    let stale = play(task("save this as budget.txt"), editor, click, None, true);
    assert_eq!(stale.editor.written, [r"C:\old\budget.txt"]);
    assert!(stale.not_confirmed(), "{}", stale.message());

    let typed = asked(
        "save this as budget.txt",
        vec![FILE.into(), SAVE_AS.into(), name("budget.txt"), SAVE.into()],
    );
    assert_eq!(typed.editor.written, [r"C:\plans\budget.txt"]);
    assert!(typed.done(), "{}", typed.message());
}

#[test]
fn one_save_order_counts_for_one_file() {
    let editor = Editor {
        moves: true,
        ..Editor::default()
    };
    let acts = then(
        save_as("budget.txt"),
        &[
            FILE,
            SAVE_AS,
            &name("budget.txt"),
            &name("budget.txt"),
            SAVE,
            SAVE,
        ],
    );
    let ran = play(task("save this as budget.txt"), editor, acts, None, true);
    assert_eq!(
        ran.editor.written,
        [r"C:\plans\budget.txt", r"C:\other\budget.txt"]
    );
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_save_after_a_correction_counts_only_the_corrected_file() {
    let retried = |path: &str| {
        vec![
            FILE.into(),
            SAVE_AS.into(),
            name(path),
            name(path),
            SAVE.into(),
        ]
    };
    for (what, files, acts) in [
        (
            "old then new",
            [BUDGET, RECIPE],
            [retried(BUDGET), save_as(RECIPE)].concat(),
        ),
        (
            "new then old",
            [RECIPE, BUDGET],
            [save_as(RECIPE), retried(BUDGET)].concat(),
        ),
    ] {
        let mut planned = task(r"save this to C:\plans\budget.txt");
        planned.task.instruct(r"no, save it to C:\plans\recipe.txt");
        let ran = play(planned, Editor::default(), acts, None, true);
        assert_eq!(ran.editor.written, files, "{what}");
        assert!(ran.not_confirmed(), "{what}: {}", ran.message());
    }
}

#[test]
fn a_correction_replaces_only_the_order_just_before_it() {
    let mut planned = task(r"save this to C:\plans\budget.txt");
    planned.task.instruct(r"save it to C:\plans\coffee.txt");
    planned.task.instruct(r"no, save it to C:\plans\recipe.txt");
    let ran = play(planned, Editor::default(), save_as(RECIPE), None, true);
    assert_eq!(ran.editor.written, [RECIPE]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_save_before_a_new_order_and_the_corrected_save_both_count() {
    let mut acts = save_as(BUDGET);
    acts.push(BOLD.into());
    acts.push(BOLD.into());
    acts.extend(save_as(RECIPE));
    let corrections = [
        (5, r"save it to C:\plans\coffee.txt".to_owned()),
        (6, r"no, save it to C:\plans\recipe.txt".to_owned()),
    ];
    let ran = play_with(
        task(r"save this to C:\plans\budget.txt"),
        Editor::default(),
        acts,
        &corrections,
        true,
        |_| "All finished.".to_owned(),
    );
    assert_eq!(ran.editor.written, [BUDGET, RECIPE]);
    assert!(ran.done(), "{}", ran.message());
}

#[test]
fn text_typed_in_another_box_of_the_save_dialog_is_not_the_file_name() {
    let mut acts = save_as(BUDGET);
    acts.insert(
        2,
        format!(
            r#""do":"type","name":"Tags:","text":{}"#,
            serde_json::json!("secret")
        ),
    );
    let ran = play(
        task(r"save this to C:\plans\budget.txt"),
        Editor::default(),
        acts,
        None,
        true,
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert!(ran.not_confirmed(), "{}", ran.message());
}

#[test]
fn a_key_press_that_may_change_the_note_blocks_done_for_a_save() {
    let focus = r#""do":"focus","name":"Text editor""#;
    let tab = r#""do":"press","keys":"tab""#;
    let select = r#""do":"press","keys":"ctrl+a""#;
    for (what, key, done) in [("tab", tab, false), ("ctrl+a", select, true)] {
        let mut acts = vec![key.to_owned(), focus.into()];
        acts.extend(save_as(BUDGET));
        let ran = play(
            task(r"save this to C:\plans\budget.txt"),
            Editor::default(),
            acts,
            None,
            true,
        );
        assert_eq!(ran.editor.written, [BUDGET], "{what}");
        assert_eq!(ran.done(), done, "{what}: {}", ran.message());
    }
    let mut acts = vec![focus.to_owned()];
    acts.extend(save_as(BUDGET));
    let ran = play(
        task(r"save this to C:\plans\budget.txt"),
        Editor::default(),
        acts,
        None,
        true,
    );
    assert!(ran.done(), "{}", ran.message());
}

#[test]
fn a_prefilled_file_name_never_reaches_the_model_or_the_kept_ending() {
    const CANARY: &str = "Froststone.txt";
    let editor = Editor {
        held: CANARY.into(),
        ..Editor::default()
    };
    let click = vec![FILE.into(), SAVE_AS.into(), SAVE.into()];
    let say = move |prompt: &str| {
        if prompt.contains(CANARY) {
            format!("Saved to {CANARY}")
        } else {
            "All finished.".to_owned()
        }
    };
    let ran = play_with(task("save the note"), editor, click, &[], true, say);
    assert_eq!(ran.editor.written, [format!(r"C:\plans\{CANARY}")]);
    assert!(ran.not_confirmed(), "{}", ran.message());
    assert!(
        ran.prompts.iter().all(|prompt| !prompt.contains(CANARY)),
        "{:?}",
        ran.prompts.last()
    );
    for text in [
        ran.message().to_owned(),
        ran.ended.pill.clone().unwrap_or_default(),
        ran.ended.ending.clone(),
        ran.ended.answer.clone().unwrap_or_default(),
    ] {
        assert!(!text.contains(CANARY), "{text}");
    }

    let named = asked(r"save this to C:\plans\budget.txt", save_as(BUDGET));
    assert!(
        named
            .prompts
            .last()
            .unwrap()
            .contains(r#"saved "budget.txt""#),
        "{:?}",
        named.prompts.last()
    );
}

#[test]
fn a_proven_done_states_howls_own_fact_and_drops_the_model_sentence() {
    let made_up = r"C:\test-2040\test\test\test.txt";
    let said = format!("Saved the note to {made_up} and emailed Sam.");
    let ran = play_saying(
        task(r"save this to C:\plans\budget.txt"),
        Editor::default(),
        save_as(BUDGET),
        false,
        {
            let said = said.clone();
            move |_| said.clone()
        },
    );
    assert!(ran.done(), "{}", ran.message());
    assert_eq!(ran.message(), "Done: Howl saw the file saved.");
    assert_eq!(
        ran.ended.pill.as_deref(),
        Some("Done: Howl saw the file saved.")
    );
    assert_eq!(ran.ended.ending, "Done: Howl saw the file saved.");
    assert_eq!(ran.ended.answer, None);
    for text in [
        ran.message(),
        ran.ended.ending.as_str(),
        ran.ended.pill.as_deref().unwrap_or(""),
        ran.ended.answer.as_deref().unwrap_or(""),
    ] {
        assert!(!text.contains(made_up), "{text}");
    }

    let close = play_saying(
        task("close it"),
        Editor::default(),
        vec![CLOSE.into()],
        false,
        {
            let said = said.clone();
            move |_| said.clone()
        },
    );
    assert!(close.done(), "{}", close.message());
    assert_eq!(close.message(), "Done: Howl saw the window close.");
    assert_eq!(close.ended.answer, None);

    let both = play_saying(
        task(r"save this to C:\plans\budget.txt and close Editor"),
        Editor::default(),
        then(save_as(BUDGET), &[CLOSE]),
        false,
        {
            let said = said.clone();
            move |_| said.clone()
        },
    );
    assert!(both.done(), "{}", both.message());
    assert_eq!(
        both.message(),
        "Done: Howl saw the file saved and the window closed."
    );
    assert_eq!(both.ended.answer, None);

    let typing = play_saying(
        task("write Milk in the note"),
        Editor::default(),
        vec![note("Milk")],
        true,
        |_| "Wrote Milk in the note.".to_owned(),
    );
    assert!(typing.done(), "{}", typing.message());
    assert_eq!(typing.message(), "Done: Wrote Milk in the note.");

    let unconfirmed = play_saying(
        task(r"save this to C:\plans\budget.txt and email Sam"),
        Editor::default(),
        save_as(BUDGET),
        true,
        {
            let said = said.clone();
            move |_| said.clone()
        },
    );
    assert!(unconfirmed.not_confirmed(), "{}", unconfirmed.message());
    assert!(
        unconfirmed.message().contains(&said),
        "{}",
        unconfirmed.message()
    );
}

/// Serializes tests that leave a suggestion in the in-memory slot, and clears whatever an
/// earlier test left before and after.
struct Suggesting {
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl Suggesting {
    fn new() -> Self {
        let lock = crate::notes_window::SUGGESTION_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::notes_window::task_started();
        Self { _lock: lock }
    }
}

impl Drop for Suggesting {
    fn drop(&mut self) {
        crate::notes_window::task_started();
    }
}

fn offered() -> Option<String> {
    crate::notes_window::opening_preferences("", "Editor.exe")
}

fn main_acts() -> Vec<String> {
    vec![
        FILE.into(),
        SAVE.into(),
        SAVE_AS.into(),
        name(BUDGET),
        SAVE.into(),
    ]
}

fn main_observe(editor: Editor, options: RunOptions) -> Ran {
    let mut planned = task(SAVE_REQUEST);
    observe(&mut planned, editor, main_acts(), options)
}

fn corrected_run(editor: Editor, correction: &str) -> Ran {
    main_observe(editor, RunOptions::correcting(&[(2, correction)]))
}

fn assert_unspoken(ran: &Ran, sentence: &str) {
    let mut texts = vec![
        ("result line", ran.message().to_owned()),
        ("ending", ran.ended.ending.clone()),
        ("request", ran.ended.request.clone()),
    ];
    for (name, text) in [
        ("pill", &ran.ended.pill),
        ("answer", &ran.ended.answer),
        ("note", &ran.ended.note),
        ("remembered", &ran.remembered),
    ] {
        if let Some(text) = text {
            texts.push((name, text.clone()));
        }
    }
    for (name, text) in texts {
        assert!(
            !text.contains(sentence),
            "{name} holds the sentence: {text}"
        );
    }
    for (what, texts) in [("preview", &ran.previews), ("prompt", &ran.prompts)] {
        for text in texts {
            assert!(
                !text.contains(sentence),
                "{what} holds the sentence: {text}"
            );
        }
    }
    for entry in &ran.logged {
        let line = entry.line();
        assert!(!line.contains(sentence), "activity log holds it: {line}");
    }
    for act in &ran.editor.acts {
        assert!(!act.contains(sentence), "editor received it: {act}");
    }
}

#[test]
fn a_corrected_click_that_saved_the_requested_file_suggests_a_preference_for_that_apps_notes() {
    let _slot = Suggesting::new();
    let ran = corrected_run(Editor::default(), SAVE_CORRECTION);
    assert_eq!(ran.editor.written, [BUDGET]);
    assert!(ran.not_confirmed(), "{}", ran.message());
    assert!(ran.ended.carried_out);
    assert_eq!(ran.ended.teaches.as_deref(), Some("editor"));
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered().as_deref(), Some(SENTENCE));
    assert_eq!(offered(), None, "opening the window once takes it");

    let ran = corrected_run(Editor::default(), SAVE_CORRECTION);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(
        crate::notes_window::opening_preferences("", "Other.exe"),
        None,
        "another app's window takes it without showing it"
    );
    assert_eq!(offered(), None);

    let ran = corrected_run(Editor::default(), SAVE_CORRECTION);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(
        crate::notes_window::opening_preferences("Use Ctrl+S", "Editor.exe"),
        None,
        "saved preferences are never overwritten"
    );
    assert_eq!(offered(), None, "and the suggestion was taken");
}

#[test]
fn a_requested_path_in_another_case_suggests_the_same_preference() {
    let _slot = Suggesting::new();
    let request = r"save this to C:\Plans\Budget.txt";
    let path = r"C:\Plans\Budget.txt";
    let mut planned = task(request);
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        SAVE_AS.into(),
        name(path),
        SAVE.into(),
    ];
    let ran = observe(
        &mut planned,
        Editor::default(),
        acts,
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [path]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered().as_deref(), Some(SENTENCE));
}

#[test]
fn an_ignored_suggestion_leaves_the_notes_file_and_every_record_unchanged() {
    let _slot = Suggesting::new();
    let dir = notes_dir("zipl601-ignored");
    let path = dir.join("notes.json");
    let file = NotesFile::at(&path);
    let mut notes = Notes::default();
    notes.set_app("other", "Keep the ledger tidy").unwrap();
    file.save(&notes).unwrap();
    let before = std::fs::read(&path).unwrap();

    let ran = corrected_run(Editor::default(), SAVE_CORRECTION);
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(
        !String::from_utf8(before.clone())
            .unwrap()
            .contains(SENTENCE)
    );
    assert_eq!(offered().as_deref(), Some(SENTENCE));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "opening the window does not save it either"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_next_task_clears_a_suggestion_no_window_took() {
    let _slot = Suggesting::new();
    let ran = corrected_run(Editor::default(), SAVE_CORRECTION);
    assert_eq!(ran.editor.written, [BUDGET]);
    let second = asked("close it", vec![CLOSE.into()]);
    assert_eq!(second.ended.teaches, None);
    assert_eq!(offered(), None);
}

#[test]
fn no_correction_suggests_nothing() {
    let _slot = Suggesting::new();
    let ran = asked(SAVE_REQUEST, save_as(BUDGET));
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_correction_that_only_changes_the_file_name_suggests_nothing() {
    let _slot = Suggesting::new();
    let correction = format!("no, save it to {BUDGET} instead");
    let ran = corrected_run(Editor::default(), &correction);
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_click_already_sent_before_the_correction_suggests_nothing() {
    let _slot = Suggesting::new();
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        SAVE.into(),
        CANCEL.into(),
        FILE.into(),
        SAVE_AS.into(),
        name(BUDGET),
        SAVE.into(),
    ];
    let mut planned = task(SAVE_REQUEST);
    let ran = observe(
        &mut planned,
        Editor {
            save_opens_dialog: true,
            ..Editor::default()
        },
        acts,
        RunOptions::correcting(&[(3, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn two_corrections_suggest_nothing() {
    let _slot = Suggesting::new();
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        SAVE_AS.into(),
        name(BUDGET),
        name(BUDGET),
        SAVE.into(),
    ];
    let mut planned = task(SAVE_REQUEST);
    let ran = observe(
        &mut planned,
        Editor::default(),
        acts,
        RunOptions::correcting(&[(2, SAVE_CORRECTION), (4, "actually, use Save As")]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn an_answer_to_a_question_is_not_a_correction_and_suggests_nothing() {
    let _slot = Suggesting::new();
    let mut planned = task(SAVE_REQUEST);
    let first = observe(
        &mut planned,
        Editor::default(),
        Vec::new(),
        RunOptions::new().asking("Which file?").answer(true),
    );
    assert!(first.ended.asked);
    assert!(first.editor.written.is_empty());
    planned.instruct(SAVE_CORRECTION);
    let second = observe(
        &mut planned,
        first.editor,
        save_as(BUDGET),
        RunOptions::new().answer(true),
    );
    assert_eq!(second.editor.written, [BUDGET]);
    assert_unspoken(&second, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_correction_that_limits_itself_to_this_time_suggests_nothing() {
    let _slot = Suggesting::new();
    let ran = corrected_run(Editor::default(), "no, use Save As this time");
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_correction_that_keeps_the_original_too_suggests_nothing() {
    let _slot = Suggesting::new();
    for correction in [
        "no, keep the original too",
        "no, use Save As, keep the original too",
    ] {
        let ran = corrected_run(Editor::default(), correction);
        assert_eq!(ran.editor.written, [BUDGET]);
        assert_unspoken(&ran, SENTENCE);
        assert_eq!(offered(), None, "{correction}");
    }
}

#[test]
fn stopping_after_the_corrected_save_suggests_nothing() {
    let _slot = Suggesting::new();
    let stop = Rc::new(Cell::new(false));
    let editor = Editor {
        stop_when_saved: Some(stop.clone()),
        ..Editor::default()
    };
    let ran = main_observe(
        editor,
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]).stopping(stop.clone()),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert!(stop.get(), "Stop was pressed while the save ran");
    assert!(
        matches!(ran.ended.result.outcome, StepOutcome::Stopped),
        "{}",
        ran.message()
    );
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_failed_save_suggests_nothing() {
    let _slot = Suggesting::new();
    let ran = main_observe(
        Editor {
            disk: Disk::Unchanged,
            ..Editor::default()
        },
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert!(ran.editor.written.is_empty());
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn saving_a_different_file_suggests_nothing() {
    let _slot = Suggesting::new();
    let ran = main_observe(
        Editor {
            renames_on_save: Some(RECIPE),
            ..Editor::default()
        },
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [RECIPE]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_prefilled_file_name_not_typed_by_howl_suggests_nothing() {
    let _slot = Suggesting::new();
    let acts = vec![FILE.into(), SAVE.into(), SAVE_AS.into(), SAVE.into()];
    let mut planned = task(SAVE_REQUEST);
    let ran = observe(
        &mut planned,
        Editor {
            held: BUDGET.into(),
            ..Editor::default()
        },
        acts,
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn typing_another_name_before_the_requested_one_suggests_nothing() {
    let _slot = Suggesting::new();
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        SAVE_AS.into(),
        name(RECIPE),
        name(BUDGET),
        SAVE.into(),
    ];
    let mut planned = task(SAVE_REQUEST);
    let ran = observe(
        &mut planned,
        Editor::default(),
        acts,
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_request_asking_for_more_than_the_save_suggests_nothing() {
    let _slot = Suggesting::new();
    let request = r"save this to C:\plans\budget.txt and email Sam";
    let mut planned = task(request);
    let ran = observe(
        &mut planned,
        Editor::default(),
        main_acts(),
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn asking_a_question_after_the_corrected_save_suggests_nothing() {
    let _slot = Suggesting::new();
    let ran = main_observe(
        Editor::default(),
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]).asking("Should I also email it?"),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert!(ran.ended.asked);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_bare_name_request_typed_into_the_save_dialog_suggests_a_preference() {
    let _slot = Suggesting::new();
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        SAVE_AS.into(),
        name("budget.txt"),
        SAVE.into(),
    ];
    let mut planned = task("save this as budget.txt");
    let ran = observe(
        &mut planned,
        Editor::default(),
        acts,
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered().as_deref(), Some(SENTENCE));
}

#[test]
fn a_masked_button_name_suggests_nothing() {
    let _slot = Suggesting::new();
    let mut planned = task(SAVE_REQUEST);
    let mut notes = Notes::default();
    notes.set_app("editor", "The Save menu is old").unwrap();
    planned.set_context(Context {
        notes,
        recent: Vec::new(),
    });
    let ran = observe(
        &mut planned,
        Editor::default(),
        main_acts(),
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_masked_replacement_button_name_suggests_nothing() {
    let _slot = Suggesting::new();
    let mut planned = task(SAVE_REQUEST);
    let mut notes = Notes::default();
    notes.set_app("editor", "The Save As menu is old").unwrap();
    planned.set_context(Context {
        notes,
        recent: Vec::new(),
    });
    let ran = observe(
        &mut planned,
        Editor::default(),
        main_acts(),
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn a_button_name_too_long_for_the_field_suggests_nothing() {
    let _slot = Suggesting::new();
    let acts = vec![
        FILE.into(),
        SAVE.into(),
        click(LONG_SAVE_AS),
        name(BUDGET),
        SAVE.into(),
    ];
    let correction = format!("no, use {LONG_SAVE_AS}");
    let mut planned = task(SAVE_REQUEST);
    let ran = observe(
        &mut planned,
        Editor {
            long_save_as: true,
            ..Editor::default()
        },
        acts,
        RunOptions::correcting(&[(2, &correction)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_unspoken(&ran, SENTENCE);
    assert_eq!(offered(), None);
}

#[test]
fn the_zip484_wrong_credit_fixtures_still_receive_a_suggestion() {
    let _slot = Suggesting::new();
    let ran = main_observe(
        Editor {
            save_opens_dialog: true,
            ..Editor::default()
        },
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET]);
    assert_eq!(
        offered().as_deref(),
        Some(SENTENCE),
        "fx-asks: plain Save was dropped, so its opening the dialog is unseen"
    );

    let ran = main_observe(
        Editor {
            writes_extra_file: true,
            ..Editor::default()
        },
        RunOptions::correcting(&[(2, SAVE_CORRECTION)]),
    );
    assert_eq!(ran.editor.written, [BUDGET, r"C:\plans\budget-1.txt"]);
    assert_eq!(
        offered().as_deref(),
        Some(SENTENCE),
        "fx-extra: the extra file is unseen"
    );
}
