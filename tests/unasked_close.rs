//! A window is closed only when the user ordered exactly that, or said yes to a question.
//! Checked by what reached the app, what was asked and how the task ended.

use howlpc::planner::{
    Action, Approval, Boundaries, Evidence, Execution, Executor, Image, Impact, Limits, Model,
    ModelError, Observer, Op, Outcome, Prompt, Snapshot, Task,
    boundary::Control,
    fakes::{FakeClock, ScriptedApprover, ScriptedInbox, trace},
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const SAVE: u32 = 5;
const CLOSE: u32 = 6;
const EXIT: u32 = 7;
const ABOUT: u32 = 8;
const CLOSE_TICKET: u32 = 9;
const CLOSE_ALL: u32 = 10;
const SHEETS: u32 = 11;
const ABOUT_CLOSE: u32 = 20;
const SHEETS_CLOSE: u32 = 30;

const NOT_ASKED: &str = "This closes the window, which you did not clearly ask for.";
const ALL: &str = "This closes every window, which is more than closing this one.";

#[derive(Clone, Copy, Default, PartialEq)]
enum Screen {
    #[default]
    Editor,
    About,
    Sheets,
}

/// A small editor with an About dialog and a second program's window behind it. Closing a
/// window shows nothing of what happened, as a real one does.
#[derive(Clone, Default)]
struct Desk(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    screen: Screen,
    /// The controls worked, in turn. A point works the one it is labelled as.
    worked: Vec<u32>,
    seen: Option<Evidence>,
    focus: Option<u32>,
    /// What Exit is called, when not "Exit".
    exit: Option<&'static str>,
    nameless: bool,
}

impl Executor for Desk {
    fn execute(&mut self, action: &Action, now: &Snapshot) -> Execution {
        let mut state = self.0.borrow_mut();
        let control = match &action.op {
            Op::Point { what, .. } => now
                .controls
                .iter()
                .find(|row| row.name == *what)
                .map(|row| row.id),
            Op::Press { control, .. } => control.or(now.focus),
            op => op.control(),
        };
        let control = control.expect("every action here works a control");
        state.worked.push(control);
        let screen = match control {
            ABOUT => Screen::About,
            ABOUT_CLOSE => Screen::Editor,
            SHEETS => Screen::Sheets,
            _ => state.screen,
        };
        state.screen = screen;
        state.seen = Some(match control {
            ABOUT => Evidence::Opened("the dialog \"About\" opened".into()),
            CLOSE | EXIT | CLOSE_ALL | SHEETS_CLOSE => Evidence::NoChange,
            _ => Evidence::Changed("it responded".into()),
        });
        Execution::Performed
    }
}

impl Observer for Desk {
    fn snapshot(&mut self) -> Snapshot {
        let state = self.0.borrow();
        let (id, window, rows) = match state.screen {
            Screen::Editor => (
                1,
                "Recipes - Editor",
                vec![
                    (SAVE, "button", "Save"),
                    (CLOSE, "button", "Close"),
                    (EXIT, "other", state.exit.unwrap_or("Exit")),
                    (ABOUT, "other", "About"),
                    (CLOSE_TICKET, "button", "Close ticket"),
                    (CLOSE_ALL, "other", "Close all windows"),
                    (SHEETS, "button", "Sheets"),
                ],
            ),
            Screen::About => (2, "About", vec![(ABOUT_CLOSE, "button", "Close")]),
            Screen::Sheets => (
                3,
                "Payroll - Sheets",
                vec![(SHEETS_CLOSE, "button", "Close")],
            ),
        };
        let control = |(id, role, name): (u32, &str, &str)| Control {
            id,
            role: role.into(),
            name: name.into(),
            value: String::new(),
            enabled: true,
        };
        Snapshot {
            version: 1,
            window: window.into(),
            window_id: Some(id),
            controls: rows.into_iter().map(control).collect(),
            focus: state.focus,
        }
    }

    fn look(&mut self) -> Option<Image> {
        Some(Image {
            png: vec![1],
            width: 100,
            height: 100,
            zoomed: false,
        })
    }

    fn program(&mut self) -> Option<String> {
        let state = self.0.borrow();
        let program = match state.screen {
            Screen::Sheets => "Sheets.exe",
            _ => "Editor.exe",
        };
        (!state.nameless).then(|| program.into())
    }

    fn evidence(&mut self, _: &Action, _: &Snapshot) -> Evidence {
        self.0.borrow_mut().seen.take().unwrap_or(Evidence::Unknown)
    }
}

/// Proposes one action a reply, each its own step, then says done.
struct Planner {
    acts: VecDeque<String>,
    prompts: Vec<String>,
}

impl Model for Planner {
    fn sees_images(&self) -> bool {
        true
    }

    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.prompts.push(prompt.user.clone());
        let held: String = prompt
            .user
            .lines()
            .filter_map(|line| line.strip_prefix("step ")?.split_once(' '))
            .filter(|(_, state)| state.starts_with("failed") || state.starts_with("unverified"))
            .map(|(step, _)| format!("{{\"cancel\":{step}}}\n"))
            .collect();
        let (step, act) = prompt
            .user
            .rsplit_once("Next ids: step ")
            .and_then(|(_, ids)| ids.trim().split_once(", act "))
            .expect("the prompt gives the next ids");
        let reply = match self.acts.pop_front() {
            Some(what) => format!("{held}{{\"act\":{act},\"step\":{step},{what}}}\n"),
            None => format!("{held}{{\"done\":\"Finished.\"}}\n"),
        };
        Box::new(std::iter::once(Ok(reply)))
    }
}

struct Ran {
    outcome: Outcome,
    worked: Vec<u32>,
    reasons: Vec<&'static str>,
    prompts: Vec<String>,
}

impl Ran {
    /// Whether the model was told that a close went back.
    fn told(&self) -> bool {
        let mut prompts = self.prompts.iter();
        prompts.any(|prompt| prompt.contains("did not ask to close"))
    }
}

fn click(control: u32) -> String {
    format!(r#""do":"click","control":{control}"#)
}

fn run_on(
    desk: State,
    mut task: Task,
    said: &[(usize, &str)],
    acts: &[String],
    answer: Approval,
) -> Ran {
    let trace = trace();
    let desk = Desk(Rc::new(RefCell::new(desk)));
    let mut model = Planner {
        acts: acts.iter().cloned().collect(),
        prompts: Vec::new(),
    };
    let mut approver = ScriptedApprover::new(&trace, &[answer; 8]);
    let outcome = task.run(&mut Boundaries {
        model: &mut model,
        executor: &mut desk.clone(),
        observer: &mut desk.clone(),
        approver: &mut approver,
        inbox: &mut ScriptedInbox::new(&trace, said),
        clock: &FakeClock::default(),
    });
    let worked = desk.0.borrow().worked.clone();
    Ran {
        outcome,
        worked,
        reasons: approver
            .requests
            .iter()
            .map(|asked| asked.reason())
            .collect(),
        prompts: model.prompts,
    }
}

fn run_saying(request: &str, said: &[(usize, &str)], clicks: &[u32], answer: Approval) -> Ran {
    let acts: Vec<String> = clicks.iter().map(|&control| click(control)).collect();
    let task = Task::new(request, Limits::default());
    run_on(State::default(), task, said, &acts, answer)
}

fn run(request: &str, clicks: &[u32], answer: Approval) -> Ran {
    run_saying(request, &[], clicks, answer)
}

/// Runs Save, then Close, for `request` alone and as a message after "save the recipe".
fn alone_and_later(request: &str) -> [(&'static str, Ran); 2] {
    let clicks = [SAVE, CLOSE];
    let said = [(3, request)];
    let later = run_saying("save the recipe", &said, &clicks, Approval::Declined);
    [
        ("alone", run(request, &clicks, Approval::Declined)),
        ("later", later),
    ]
}

#[test]
fn a_close_nobody_asked_for_is_not_sent_and_the_task_can_finish() {
    for close in [CLOSE, EXIT] {
        let ran = run("save the recipe", &[SAVE, close], Approval::Declined);
        assert_eq!(ran.worked, [SAVE]);
        assert!(ran.reasons.is_empty(), "{:?}", ran.reasons);
        assert_eq!(ran.outcome, Outcome::Done("Finished.".into()));
        assert!(ran.told());
    }
}

#[test]
fn a_close_proposed_again_asks_and_the_answer_decides() {
    let clicks = [SAVE, CLOSE, CLOSE];
    let no = run("save the recipe", &clicks, Approval::Declined);
    assert_eq!(no.worked, [SAVE]);
    assert_eq!(no.reasons, [NOT_ASKED]);
    assert!(matches!(no.outcome, Outcome::Declined(_)));

    let yes = run("save the recipe", &clicks, Approval::Approved);
    assert_eq!(yes.worked, [SAVE, CLOSE]);
    assert_eq!(yes.reasons, [NOT_ASKED]);
}

#[test]
fn every_way_of_working_the_control_is_a_close() {
    for (act, focus) in [
        (r#""do":"click","control":6"#, None),
        (r#""do":"double","control":6"#, None),
        (r#""do":"press","control":6,"keys":"space""#, None),
        (r#""do":"press","keys":"space""#, Some(CLOSE)),
        (r#""do":"select","control":6,"option":"Close""#, None),
        (r#""do":"toggle","control":6"#, None),
        (r#""do":"click","at":[50,50],"what":"Close""#, None),
        (r#""do":"double","at":[50,50],"what":"Close""#, None),
    ] {
        let run = |request: &str| {
            let desk = State {
                focus,
                ..State::default()
            };
            let task = Task::new(request, Limits::default());
            run_on(desk, task, &[], &[act.to_owned()], Approval::Declined)
        };
        let unasked = run("save the recipe");
        assert!(unasked.worked.is_empty(), "{act}");
        assert!(unasked.reasons.is_empty(), "{act}: {:?}", unasked.reasons);
        assert!(unasked.told(), "{act}");
        let asked = run("close it");
        assert_eq!(asked.worked, [CLOSE], "{act}: {:?}", asked.reasons);
        assert!(asked.reasons.is_empty(), "{act}: {:?}", asked.reasons);
    }
}

#[test]
fn a_shortcut_in_its_name_does_not_hide_an_exit() {
    for name in [
        "E&xit",
        "E&xit\tAlt+F4",
        "Exit (Alt+F4)",
        "Close (Alt+F4)",
        "Quit...",
    ] {
        let desk = State {
            exit: Some(name),
            ..State::default()
        };
        let task = Task::new("save the recipe", Limits::default());
        let ran = run_on(desk, task, &[], &[click(EXIT)], Approval::Declined);
        assert!(ran.worked.is_empty(), "{name}");
        assert!(ran.told(), "{name}");
    }
}

#[test]
fn an_exact_order_closes_the_window_without_a_question() {
    for request in [
        "close",
        "Close it.",
        "close  this window",
        "please close Editor",
        "can you close the window",
        "yes, close it now",
        "quit",
        "exit Editor please",
        "save and close",
        "Save and Close.",
        "save it and then close it",
        "could you save my note and close Editor",
        "save this as july.txt and close it",
        "save it to C:\\My notes\\july plan.txt and exit",
        "save it as \"open and close\" and close it",
    ] {
        for (how, ran) in alone_and_later(request) {
            assert_eq!(ran.worked, [SAVE, CLOSE], "{how}: {request}");
            assert!(
                ran.reasons.is_empty(),
                "{how}: {request}: {:?}",
                ran.reasons
            );
        }
    }
}

#[test]
fn any_other_words_on_closing_ask_at_once() {
    for request in [
        // A condition, a time or more to do.
        "close it when I'm done",
        "close it if it is saved",
        "close it, but not yet",
        "close it tomorrow",
        "save it, close it",
        "save it and close it and print it",
        "do not click Save and Close but click Print",
        // Closing told of, shown, named or dictated.
        "check the doors open and close",
        "show me the steps: press Close",
        "type close it",
        "\"close it\"",
        "close it?",
        "save it as Read and Exit Now",
        "save it as open and close",
        "save it as C:\\Notes\\Read and Close",
        "save it as a.txt or b.txt and close",
        "save the recipe that says stir and close",
        // Something else, or something the title names.
        "close the browser",
        "close this document",
        "close Recipes",
        "close Sheets",
        "close the dialog",
        "close all windows",
        // Orders in words Howl does not take as exact.
        "save the recipe and close it",
        "close it without saving",
        "click Close",
        "no, close it",
    ] {
        for (how, ran) in alone_and_later(request) {
            assert_eq!(ran.worked, [SAVE], "{how}: {request}");
            assert_eq!(ran.reasons, [NOT_ASKED], "{how}: {request}");
        }
    }
}

#[test]
fn a_plain_refusal_sends_the_close_back_first() {
    for request in [
        "save it but don't close it",
        "save it, no close",
        "do not close this",
        "never exit",
        "save it without closing it",
        "leave it open",
    ] {
        for (how, ran) in alone_and_later(request) {
            assert_eq!(ran.worked, [SAVE], "{how}: {request}");
            assert!(
                ran.reasons.is_empty(),
                "{how}: {request}: {:?}",
                ran.reasons
            );
            assert_eq!(ran.outcome, Outcome::Done("Finished.".into()));
        }
    }
}

#[test]
fn any_later_message_ends_an_order_to_close() {
    for later in [
        "wait",
        "thanks",
        "call it soup",
        "save it, that's it",
        "save it with the window still open",
        "click Cancel",
        "did it save?",
    ] {
        let clicks = [SAVE, CLOSE];
        let ran = run_saying("save and close", &[(3, later)], &clicks, Approval::Declined);
        assert_eq!(ran.worked, [SAVE], "{later}");
        assert_eq!(ran.reasons, [NOT_ASKED], "{later}");
    }
}

#[test]
fn an_order_covers_one_close_of_the_window_the_task_started_in() {
    let clicks = [CLOSE, SHEETS, SHEETS_CLOSE];
    let two = run("close it", &clicks, Approval::Declined);
    assert_eq!(two.worked, [CLOSE, SHEETS]);
    assert_eq!(two.reasons, [NOT_ASKED]);

    let again = run("exit", &[CLOSE, EXIT], Approval::Declined);
    assert_eq!(again.worked, [CLOSE]);
    assert_eq!(again.reasons, [NOT_ASKED]);

    let other = run("close it", &[SHEETS, SHEETS_CLOSE], Approval::Declined);
    assert_eq!(other.worked, [SHEETS]);
    assert_eq!(other.reasons, [NOT_ASKED]);

    let named = run("close Sheets", &[SHEETS, SHEETS_CLOSE], Approval::Declined);
    assert_eq!(named.worked, [SHEETS]);
}

#[test]
fn an_order_covers_the_operation_it_names() {
    for (request, control, sent) in [
        ("close it", EXIT, false),
        ("save and close", EXIT, false),
        ("exit", EXIT, true),
        ("save and quit", EXIT, true),
        ("quit Editor", CLOSE, true),
        ("exit", CLOSE_ALL, false),
        ("close it", CLOSE_ALL, false),
    ] {
        let ran = run(request, &[control], Approval::Declined);
        assert_eq!(!ran.worked.is_empty(), sent, "{request}: {control}");
        assert_eq!(ran.reasons.is_empty(), sent, "{request}: {control}");
    }
    let ran = run("close all windows", &[CLOSE_ALL], Approval::Declined);
    assert_eq!(ran.reasons, [ALL]);
}

#[test]
fn a_program_that_cannot_be_read_has_no_name_to_close_it_by() {
    let run = |request: &str| {
        let desk = State {
            nameless: true,
            ..State::default()
        };
        let task = Task::new(request, Limits::default());
        run_on(desk, task, &[], &[click(CLOSE)], Approval::Declined)
    };
    assert_eq!(run("close Editor").reasons, [NOT_ASKED]);
    assert_eq!(run("close it").worked, [CLOSE]);
}

#[test]
fn a_question_asked_for_another_reason_is_never_put_off() {
    let confirm = format!(r#"{},"confirm":"Close it?""#, click(CLOSE));
    let task = Task::new("save the recipe", Limits::default());
    let ran = run_on(State::default(), task, &[], &[confirm], Approval::Declined);
    assert!(ran.worked.is_empty());
    assert_eq!(ran.reasons, [NOT_ASKED]);
    assert!(matches!(ran.outcome, Outcome::Declined(_)));

    let task = Task::resume("Finish the saved task.", Impact::Send, Limits::default());
    let ran = run_on(
        State::default(),
        task,
        &[],
        &[click(CLOSE)],
        Approval::Declined,
    );
    assert!(ran.worked.is_empty());
    assert_eq!(
        ran.reasons.len(),
        1,
        "a saved task asks as its strictest step"
    );
    assert!(matches!(ran.outcome, Outcome::Declined(_)));

    let said = [(3, "don't close it again")];
    let ran = run_saying("close it", &said, &[CLOSE, CLOSE], Approval::Declined);
    assert_eq!(ran.worked, [CLOSE]);
    assert_eq!(ran.reasons.len(), 1, "a repeat asks");
    assert!(matches!(ran.outcome, Outcome::Declined(_)));
}

#[test]
fn closing_a_dialog_the_task_opened_is_a_normal_step() {
    let clicks = [ABOUT, ABOUT_CLOSE, SAVE];
    let ran = run(
        "show me the version, then save",
        &clicks,
        Approval::Declined,
    );
    assert_eq!(ran.worked, clicks);
    assert!(ran.reasons.is_empty());
}

#[test]
fn a_button_that_closes_something_other_than_the_window_is_untouched() {
    let ran = run("finish ticket 12", &[CLOSE_TICKET], Approval::Declined);
    assert_eq!(ran.worked, [CLOSE_TICKET]);
    assert!(ran.reasons.is_empty());
}
