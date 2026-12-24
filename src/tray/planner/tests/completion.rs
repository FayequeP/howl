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
    version: u64,
    responded: Option<UiEvent>,
    opened: Option<&'static str>,
    saved: Option<PathBuf>,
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
        match self.at {
            At::Note => &NOTE,
            At::Menu => &MENU,
            At::SaveAs => &[
                (Role::Edit, "File name:"),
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
            (At::Menu, "Save") => self.at = At::Note,
            (At::Menu, "Save As...") => self.open(At::SaveAs, "Save As"),
            (At::SaveAs, "Cancel") => self.at = At::Note,
            (At::SaveAs, "Save") if self.disk == Disk::Exists => {
                self.open(At::Question, "Confirm Save As");
            }
            (At::SaveAs, "Save") => {
                self.at = At::Note;
                let path = match self.held.contains('\\') {
                    true => self.held.clone(),
                    false => format!(r"C:\plans\{}", self.held),
                };
                if self.disk == Disk::Writes {
                    self.written.push(path.clone());
                    self.saved = Some(path.into());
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

    fn saved_file(&mut self) -> Option<PathBuf> {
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

    fn press(&mut self, _: &Chord) -> Result<bool, PressRefused> {
        Err(PressRefused::Other("no keys here".into()))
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
    prompts: Vec<String>,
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
        let reply = match self.acts.pop_front() {
            Some(what) => format!("{cancelled}{{\"act\":{act},\"step\":{step},{what}}}\n"),
            None => format!("{cancelled}{{\"done\":\"All finished.\"}}\n"),
        };
        Box::new(std::iter::once(Ok(reply)))
    }
}

struct Ran {
    ended: Ended,
    editor: Editor,
    prompts: Vec<String>,
    questions: Vec<Question>,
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

/// Runs `planned` on `editor`. The user says `correction` at outline number `.0`, and `yes`
/// answers every question.
fn play(
    mut planned: PlanTask,
    mut editor: Editor,
    acts: Vec<String>,
    correction: Option<(usize, &str)>,
    yes: bool,
) -> Ran {
    let line = CorrectionLine::default();
    let mut planner = Planner {
        acts: acts.into(),
        prompts: Vec::new(),
    };
    let (mut previews, mut questions) = (Vec::new(), Vec::new());
    let (logged, shown) = (RefCell::default(), Cell::new(0));
    let ended = run(
        &mut planned,
        &mut planner,
        &mut editor,
        People {
            presenter: &mut Recorder {
                previews: &mut previews,
                logged: &logged,
                shown: &shown,
                stop_after: usize::MAX,
                focus: None,
                drive: false,
                correction: correction.map(|(at, text)| (line.clone(), at, text.into())),
                correct_at_notice: None,
            },
            ask: &mut |question: &Question| {
                questions.push(question.clone());
                Some(match yes {
                    true => Answer::Approved,
                    false => Answer::Declined,
                })
            },
            log: &|entry| logged.borrow_mut().push(entry),
            stopped: &|| false,
            model_on: &|| true,
        },
        &mut line.clone(),
        &line,
        &SystemClock::default(),
        Duration::from_millis(50),
    );
    Ran {
        ended,
        editor,
        prompts: planner.prompts,
        questions,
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
        assert_eq!(ran.message(), "Done: All finished.");
        assert!(ran.questions.is_empty(), "{request}");
    }
    let bare = asked("save this as budget.txt", save_as("budget.txt"));
    assert!(bare.done(), "{}", bare.message());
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
