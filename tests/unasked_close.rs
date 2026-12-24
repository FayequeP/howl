//! A window is closed only when the user asked for it, or said yes to a question. Checked by
//! what reached the app, what was asked and how the task ended.

use howlpc::planner::{
    Action, Approval, Boundaries, Evidence, Execution, Executor, Limits, Model, ModelError,
    Observer, Op, Outcome, Prompt, Snapshot, Task,
    boundary::Control,
    fakes::{FakeClock, ScriptedApprover, ScriptedInbox, trace},
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

const SAVE: u32 = 5;
const CLOSE: u32 = 6;
const EXIT: u32 = 7;
const ABOUT: u32 = 8;
const CLOSE_TICKET: u32 = 9;
const DIALOG_CLOSE: u32 = 20;

/// A small editor whose About item opens a dialog of its own. Closing the window leaves
/// nothing on screen and no sign of what happened, as a real window does.
#[derive(Clone, Default)]
struct Editor(Rc<RefCell<State>>);

#[derive(Default)]
struct State {
    dialog: bool,
    gone: bool,
    clicked: Vec<u32>,
    seen: Option<Evidence>,
}

impl Editor {
    fn clicked(&self) -> Vec<u32> {
        self.0.borrow().clicked.clone()
    }
}

impl Executor for Editor {
    fn execute(&mut self, action: &Action, _: &Snapshot) -> Execution {
        let (Op::Click { control }
        | Op::Double { control }
        | Op::Press {
            control: Some(control),
            ..
        }) = action.op
        else {
            return Execution::Failed("only clicks and keys on a control here".into());
        };
        let mut state = self.0.borrow_mut();
        state.clicked.push(control);
        state.seen = Some(match control {
            ABOUT => {
                state.dialog = true;
                Evidence::Opened("the dialog \"About\" opened".into())
            }
            DIALOG_CLOSE => {
                state.dialog = false;
                Evidence::Changed("\"Close\" responded".into())
            }
            CLOSE | EXIT => {
                state.gone = true;
                Evidence::NoChange
            }
            _ => Evidence::Changed("it responded".into()),
        });
        Execution::Performed
    }
}

impl Observer for Editor {
    fn snapshot(&mut self) -> Snapshot {
        let state = self.0.borrow();
        let (id, window, rows): (u64, &str, &[(u32, &str, &str)]) = match (state.gone, state.dialog)
        {
            (true, _) => (1, "Recipes - Editor", &[]),
            (_, true) => (2, "About", &[(DIALOG_CLOSE, "button", "Close")]),
            _ => (
                1,
                "Recipes - Editor",
                &[
                    (SAVE, "button", "Save"),
                    (CLOSE, "button", "Close"),
                    (EXIT, "other", "Exit"),
                    (ABOUT, "other", "About"),
                    (CLOSE_TICKET, "button", "Close ticket"),
                ],
            ),
        };
        let control = |&(id, role, name): &(u32, &str, &str)| Control {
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
            controls: rows.iter().map(control).collect(),
            focus: None,
        }
    }

    fn evidence(&mut self, _: &Action, _: &Snapshot) -> Evidence {
        self.0.borrow_mut().seen.take().unwrap_or(Evidence::Unknown)
    }
}

/// Clicks one control a reply, each its own step, then says done. A click the last prompt
/// turned back is written again when `insists`, and otherwise left out.
struct Planner {
    clicks: VecDeque<(u32, &'static str)>,
    prompts: Vec<String>,
}

impl Model for Planner {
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
        let reply = match self.clicks.pop_front() {
            Some((control, more)) => {
                let how = if more == SPACE { "press" } else { "click" };
                format!(
                    "{held}{{\"act\":{act},\"step\":{step},\"do\":\"{how}\",\"control\":{control}{more}}}\n"
                )
            }
            None => format!("{held}{{\"done\":\"Finished.\"}}\n"),
        };
        Box::new(std::iter::once(Ok(reply)))
    }
}

struct Ran {
    outcome: Outcome,
    clicked: Vec<u32>,
    reasons: Vec<&'static str>,
    prompts: Vec<String>,
}

const PLAIN: &str = "";
const SPACE: &str = ",\"keys\":\"space\"";
const CONFIRM: &str = ",\"confirm\":\"Close it?\"";
const NOT_ASKED: &str = "This closes the window, which you did not clearly ask for.";

fn run_saying(
    request: &str,
    said: &[(usize, &str)],
    clicks: &[(u32, &'static str)],
    answer: Approval,
) -> Ran {
    let trace = trace();
    let editor = Editor::default();
    let mut model = Planner {
        clicks: clicks.iter().copied().collect(),
        prompts: Vec::new(),
    };
    let mut approver = ScriptedApprover::new(&trace, &[answer; 8]);
    let outcome = Task::new(request, Limits::default()).run(&mut Boundaries {
        model: &mut model,
        executor: &mut editor.clone(),
        observer: &mut editor.clone(),
        approver: &mut approver,
        inbox: &mut ScriptedInbox::new(&trace, said),
        clock: &FakeClock::default(),
    });
    Ran {
        outcome,
        clicked: editor.clicked(),
        reasons: approver
            .requests
            .iter()
            .map(|asked| asked.reason())
            .collect(),
        prompts: model.prompts,
    }
}

fn run(request: &str, clicks: &[u32], answer: Approval) -> Ran {
    let clicks: Vec<_> = clicks.iter().map(|&control| (control, PLAIN)).collect();
    run_saying(request, &[], &clicks, answer)
}

#[test]
fn a_close_nobody_asked_for_is_not_sent_and_the_task_can_finish() {
    for close in [CLOSE, EXIT] {
        let ran = run("save the recipe", &[SAVE, close], Approval::Declined);
        assert_eq!(ran.clicked, [SAVE]);
        assert!(
            ran.reasons.is_empty(),
            "nothing was asked: {:?}",
            ran.reasons
        );
        assert_eq!(ran.outcome, Outcome::Done("Finished.".into()));
        let told = ran.prompts.last().unwrap();
        assert!(told.contains("did not ask to close"), "{told}");
    }
}

#[test]
fn a_close_proposed_again_asks_and_the_answer_decides() {
    let clicks = [SAVE, CLOSE, CLOSE];
    let no = run("save the recipe", &clicks, Approval::Declined);
    assert_eq!(no.clicked, [SAVE]);
    assert_eq!(no.reasons, [NOT_ASKED]);
    assert!(matches!(no.outcome, Outcome::Declined(_)));

    let yes = run("save the recipe", &clicks, Approval::Approved);
    assert_eq!(yes.clicked, [SAVE, CLOSE]);
    assert_eq!(yes.reasons, [NOT_ASKED]);
}

#[test]
fn the_space_key_on_close_is_a_close_too() {
    let clicks = [(SAVE, PLAIN), (CLOSE, SPACE)];
    let unasked = run_saying("save the recipe", &[], &clicks, Approval::Declined);
    assert_eq!(unasked.clicked, [SAVE]);
    assert!(unasked.reasons.is_empty(), "{:?}", unasked.reasons);
    let asked = run_saying("save and close", &[], &clicks, Approval::Declined);
    assert_eq!(asked.clicked, [SAVE, CLOSE]);
    assert!(asked.reasons.is_empty(), "{:?}", asked.reasons);
}

#[test]
fn a_question_the_model_adds_is_still_asked_at_once() {
    let clicks = [(SAVE, PLAIN), (CLOSE, CONFIRM)];
    let ran = run_saying("save the recipe", &[], &clicks, Approval::Declined);
    assert_eq!(ran.clicked, [SAVE]);
    assert_eq!(ran.reasons, [NOT_ASKED]);
    assert!(matches!(ran.outcome, Outcome::Declined(_)));
}

#[test]
fn a_close_the_user_asked_for_is_sent_without_a_question() {
    for request in [
        "save and close",
        "save the recipe and close it",
        "save it, then close the window",
        "save it. Close the editor.",
        "close Editor",
        "please save this and then close the editor",
        "can you save it and close it?",
        "save the recipe and exit",
        "save it and quit the editor",
        "close it without saving",
        "don't print it, but save it and close it",
        "save it and click Close",
        "save it and click \"Close\"",
    ] {
        let ran = run(request, &[SAVE, CLOSE], Approval::Declined);
        assert_eq!(ran.clicked, [SAVE, CLOSE], "{request}");
        assert!(ran.reasons.is_empty(), "{request}: {:?}", ran.reasons);
    }
}

#[test]
fn words_that_only_mention_closing_ask_for_no_close() {
    for request in [
        "save it but don't close it",
        "save it and leave it open, do not close",
        "save the recipe before I close it",
        "save it, I'll close it myself",
        "did it close? save it",
        "write \"close the window\" and save it",
        "save the closed orders",
        "save it and close the dialog",
    ] {
        let ran = run(request, &[SAVE, CLOSE], Approval::Declined);
        assert_eq!(ran.clicked, [SAVE], "{request}");
    }
}

#[test]
fn words_on_closing_howl_cannot_follow_ask_at_once() {
    for request in [
        "I'd like the editor closed once it is saved",
        "I want to close this",
        "I want to close this.",
        "save it by closing the editor",
    ] {
        let ran = run(request, &[SAVE, CLOSE], Approval::Declined);
        assert_eq!(ran.clicked, [SAVE], "{request}");
        assert_eq!(ran.reasons, [NOT_ASKED], "{request}");
        let told = ran.prompts.last().unwrap();
        assert!(!told.contains("did not ask"), "{request}: {told}");
    }
}

#[test]
fn only_words_howl_knows_around_an_order_let_a_close_through() {
    for (request, closes) in [
        ("save it as soup.txt and close", true),
        ("open the File menu and click Exit", true),
        ("type \"eggs\" and close the window", true),
        ("I'd like you to save this and close it", true),
        ("close it when you're done", true),
        ("once it's saved, close Recipes", true),
        ("type eggs and close it", false),
        ("write the steps: open it, save it and close it", false),
        ("save a note that the doors open and close", false),
        ("save it as open and close", false),
        ("tell Sam to save and close it", false),
        ("show me how to save and close it", false),
        ("close Excel", false),
        ("close the tab", false),
        ("close it at 5", false),
        ("close Recipes tomorrow", false),
        ("close it when I say so", false),
        ("when I'm back, close it", false),
        ("if it is saved, close it", false),
        ("save or close it", false),
        ("close it or print it", false),
        ("close it, not yet", false),
        ("can I close it", false),
        ("don't forget to close it", false),
        ("make the closing line bold", false),
    ] {
        let alone = run(request, &[SAVE, CLOSE], Approval::Declined);
        let clicks = [(SAVE, PLAIN), (CLOSE, PLAIN)];
        let said = [(3, request)];
        let later = run_saying("save the recipe", &said, &clicks, Approval::Declined);
        for (how, ran) in [("alone", alone), ("later", later)] {
            assert_eq!(ran.clicked.contains(&CLOSE), closes, "{how}: {request}");
            let asked: &[&str] = if closes { &[] } else { &[NOT_ASKED] };
            assert_eq!(ran.reasons, asked, "{how}: {request}");
        }
    }
}

#[test]
fn later_words_that_may_take_a_close_back_ask() {
    let clicks = [(SAVE, PLAIN), (CLOSE, PLAIN)];
    for later in [
        "wait",
        "no",
        "just save it",
        "save it, that's all",
        "I still need it",
        "show it to me again",
        "should I close it?",
    ] {
        let said = [(3, later)];
        let ran = run_saying("save and close", &said, &clicks, Approval::Declined);
        assert_eq!(ran.clicked, [SAVE], "{later}");
        assert_eq!(ran.reasons, [NOT_ASKED], "{later}");
    }
}

#[test]
fn the_latest_word_on_closing_wins() {
    let clicks = [(SAVE, PLAIN), (CLOSE, PLAIN)];
    for (request, later, closes) in [
        ("save and close", "no, don't close it", false),
        ("save and close", "wait, leave it open", false),
        ("save it", "and then close it", true),
        ("save and close", "call it soup", true),
        ("save and close", "did it save?", true),
        ("save and close", "yes please", true),
    ] {
        let ran = run_saying(request, &[(3, later)], &clicks, Approval::Declined);
        assert_eq!(ran.clicked.contains(&CLOSE), closes, "{request} / {later}");
    }
}

#[test]
fn closing_a_dialog_the_task_opened_is_a_normal_step() {
    let ran = run(
        "show me the version, then save",
        &[ABOUT, DIALOG_CLOSE, SAVE],
        Approval::Declined,
    );
    assert_eq!(ran.clicked, [ABOUT, DIALOG_CLOSE, SAVE]);
    assert!(ran.reasons.is_empty());
}

#[test]
fn a_button_that_closes_something_other_than_the_window_is_untouched() {
    let ran = run("finish ticket 12", &[CLOSE_TICKET], Approval::Declined);
    assert_eq!(ran.clicked, [CLOSE_TICKET]);
    assert!(ran.reasons.is_empty());
}
