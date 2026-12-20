//! The tray's hooks for gestures: a gesture outlines each control with its own wording,
//! a risky control asks through the same approve-then-rerun round trip as a click, and
//! the stop key ends a gesture before it acts.

use super::*;
use howlpc::{
    actions::{
        contract::{Action, ActionError, Receipt},
        gesture::{FixtureGestures, FixtureStep, GestureExecutor, MenuSource},
    },
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, TreeQuality, UiEvent, UiEvents, UiReader},
    },
};
use std::cell::Cell;

fn reference(id: u64) -> ElementRef {
    ElementRef { snapshot: 5, id }
}

struct Window {
    ui: FixtureUi,
    gestures: FixtureGestures,
}

impl Window {
    fn new() -> Self {
        let snapshot = Snapshot {
            version: 5,
            quality: TreeQuality::Usable,
            elements: [("File", Role::Other), ("Delete", Role::Button)]
                .into_iter()
                .enumerate()
                .map(|(id, (name, role))| Element {
                    reference: reference(id as u64),
                    role,
                    name: name.into(),
                })
                .collect(),
        };
        Self {
            ui: FixtureUi::new(snapshot.clone(), []),
            gestures: FixtureGestures::new(
                snapshot,
                vec![(
                    MenuSource::Opener(reference(0)),
                    vec!["Save as".into(), "Delete".into()],
                )],
            ),
        }
    }
}

impl UiReader for Window {
    fn snapshot(&mut self) -> Snapshot {
        self.ui.snapshot()
    }
}

impl UiEvents for Window {
    fn discard_pending(&mut self) {
        self.ui.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.ui.next_event(timeout)
    }
}

impl Scope for Window {
    fn execute(&mut self, _action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        Err(ActionError::Unavailable)
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn gestures(&mut self) -> Option<&mut dyn GestureExecutor> {
        Some(&mut self.gestures)
    }
}

#[derive(Default)]
struct Shown {
    previews: Vec<String>,
    stop: Cell<bool>,
}

impl Presenter for Shown {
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
    fn paused(&self) -> bool {
        false
    }

    fn about_to_act(&mut self, preview: &Preview) -> Proceed {
        self.previews.push(preview.text.clone());
        Proceed::Act
    }

    fn stopped(&self) -> bool {
        self.stop.get()
    }
}

fn say(window: &mut Window, shown: &mut Shown, command: &str) -> StepResult {
    execute_command_in_window(
        window,
        shown,
        command,
        false,
        None,
        None,
        None,
        Duration::from_millis(50),
    )
}

#[test]
fn a_right_click_is_shown_in_its_own_words_and_reported_done() {
    let mut window = Window::new();
    let mut shown = Shown::default();
    let result = say(&mut window, &mut shown, "right-click File");
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(shown.previews, ["Right-clicking \"File\""]);
    assert_eq!(result.message, "Done: right-clicked \"File\".");
}

#[test]
fn a_menu_item_named_delete_asks_and_runs_only_after_that_exact_approval() {
    let mut window = Window::new();
    let mut shown = Shown::default();
    let result = say(&mut window, &mut shown, "choose Delete from the File menu");
    assert_eq!(
        result.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete)
    );
    let confirmation = result.confirmation.expect("the tray asks about Delete");
    assert_eq!(confirmation.target, "Delete");
    assert!(
        !window
            .gestures
            .log
            .iter()
            .any(|step| matches!(step, FixtureStep::Chose(_)))
    );

    let mut shown = Shown::default();
    let result = execute_approved_in_window(
        &mut window,
        &mut shown,
        &confirmation,
        None,
        Duration::from_millis(50),
    );
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(
        window.gestures.log.last(),
        Some(&FixtureStep::Chose("Delete".into()))
    );
    assert_eq!(
        shown.previews,
        [
            "Opening \"File\" to choose \"Delete\"",
            "Choosing \"Delete\""
        ]
    );
}

#[test]
fn the_stop_key_ends_a_gesture_before_it_acts() {
    let mut window = Window::new();
    let mut shown = Shown::default();
    shown.stop.set(true);
    let result = say(&mut window, &mut shown, "double-click File");
    assert_eq!(result.outcome, StepOutcome::Stopped);
    assert!(window.gestures.log.is_empty());
}

/// A window with any controls, whose element actions are recorded and refused, and
/// whose gestures run in memory.
struct Desk {
    ui: FixtureUi,
    gestures: FixtureGestures,
    executed: Vec<Action>,
    /// Each control's runtime id, by position; empty when the window has none.
    identities: Vec<Vec<i32>>,
}

impl Desk {
    fn new(controls: &[(&str, Role)], menus: Vec<(MenuSource, Vec<String>)>) -> Self {
        let snapshot = Snapshot {
            version: 5,
            quality: TreeQuality::Usable,
            elements: controls
                .iter()
                .enumerate()
                .map(|(id, (name, role))| Element {
                    reference: reference(id as u64),
                    role: *role,
                    name: (*name).into(),
                })
                .collect(),
        };
        Self {
            ui: FixtureUi::new(snapshot.clone(), []),
            gestures: FixtureGestures::new(snapshot, menus),
            executed: Vec::new(),
            identities: Vec::new(),
        }
    }

    fn chose(&self) -> Vec<String> {
        self.gestures
            .log
            .iter()
            .filter_map(|step| match step {
                FixtureStep::Chose(item) => Some(item.clone()),
                _ => None,
            })
            .collect()
    }
}

impl UiReader for Desk {
    fn snapshot(&mut self) -> Snapshot {
        self.ui.snapshot()
    }

    fn identity(&mut self, element: ElementRef) -> Option<Vec<i32>> {
        self.identities.get(element.id as usize).cloned()
    }
}

impl UiEvents for Desk {
    fn discard_pending(&mut self) {
        self.ui.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.ui.next_event(timeout)
    }
}

impl Scope for Desk {
    fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        self.executed.push(action.clone());
        Err(ActionError::Unavailable)
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn gestures(&mut self) -> Option<&mut dyn GestureExecutor> {
        Some(&mut self.gestures)
    }
}

fn approve(desk: &mut Desk, confirmation: &ConfirmationDetail) -> StepResult {
    execute_approved_in_window(
        desk,
        &mut Shown::default(),
        confirmation,
        None,
        Duration::from_millis(50),
    )
}

fn notes_desk() -> Desk {
    Desk::new(
        &[
            ("Notes", Role::Other),
            ("Rename", Role::Button),
            ("Delete", Role::Button),
        ],
        vec![(
            MenuSource::ContextOf(reference(0)),
            vec!["Rename".into(), "Delete".into()],
        )],
    )
}

#[test]
fn right_click_and_choose_is_one_gesture_not_a_click_on_a_window_control() {
    let mut desk = notes_desk();
    let result = execute_command_in_window(
        &mut desk,
        &mut Shown::default(),
        "right-click Notes and choose Delete",
        true,
        None,
        None,
        None,
        Duration::from_millis(50),
    );
    assert_eq!(
        result.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete)
    );
    let confirmation = result.confirmation.expect("the menu item asks");
    assert_eq!(
        confirmation
            .gesture
            .as_ref()
            .map(|g| g.words.sentence.as_str()),
        Some("Choose \"Delete\" from the context menu of \"Notes\"")
    );
    assert!(
        desk.executed.is_empty(),
        "the window's Delete button is untouched"
    );

    let result = approve(&mut desk, &confirmation);
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(desk.chose(), ["Delete"]);
    assert!(desk.executed.is_empty());
}

#[test]
fn a_drag_between_two_risky_controls_asks_about_each_and_then_runs() {
    let mut desk = Desk::new(
        &[("Delete draft", Role::Other), ("Send", Role::Other)],
        Vec::new(),
    );
    let mut shown = Shown::default();
    let result = say_to(&mut desk, &mut shown, "drag Delete draft to Send");
    let first = result.confirmation.expect("the source asks");
    assert_eq!(
        (first.target.as_str(), first.impact),
        ("Delete draft", Impact::Delete)
    );

    let result = approve(&mut desk, &first);
    let second = result.confirmation.expect("the destination asks too");
    assert_eq!(
        (second.target.as_str(), second.impact),
        ("Send", Impact::Send)
    );
    assert!(desk.gestures.log.is_empty(), "nothing ran on one approval");
    assert_eq!(
        second.gesture.as_ref().map(|g| g.approved.len()),
        Some(2),
        "both approvals travel with the question"
    );

    let result = approve(&mut desk, &second);
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(
        desk.gestures.log,
        [FixtureStep::Dragged(reference(0), reference(1))]
    );
}

#[test]
fn one_yes_never_covers_two_controls_with_the_same_name() {
    let mut desk = Desk::new(
        &[("Delete", Role::Other)],
        vec![(
            MenuSource::ContextOf(reference(0)),
            vec!["Rename".into(), "Delete".into()],
        )],
    );
    let mut shown = Shown::default();
    let result = say_to(
        &mut desk,
        &mut shown,
        "choose Delete from the context menu of Delete",
    );
    let opener = result.confirmation.expect("the opener asks");
    let result = approve(&mut desk, &opener);
    assert_eq!(
        result.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete),
        "the item asks for its own yes"
    );
    assert!(desk.chose().is_empty());
    let result = approve(&mut desk, &result.confirmation.unwrap());
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(desk.chose(), ["Delete"]);
}

#[test]
fn an_approval_does_not_move_to_another_control_with_a_similar_name() {
    let menu = |desk_names: &[(&str, Role)]| {
        Desk::new(
            desk_names,
            vec![(
                MenuSource::ContextOf(reference(0)),
                vec!["Rename".into(), "Delete".into()],
            )],
        )
    };
    let mut desk = menu(&[("Report A", Role::Other)]);
    let mut shown = Shown::default();
    let result = say_to(
        &mut desk,
        &mut shown,
        "choose Delete from the context menu of Report",
    );
    let confirmation = result.confirmation.expect("Delete asks");

    let mut moved = menu(&[("Report B", Role::Other)]);
    let result = approve(&mut moved, &confirmation);
    assert_eq!(
        result.outcome,
        StepOutcome::ActionFailed(ActionError::StaleTarget)
    );
    assert!(
        moved.gestures.log.is_empty(),
        "the menu of Report B never opened"
    );
}

#[test]
fn a_menu_without_the_item_is_reported_as_opened_and_not_retried() {
    let mut desk = Desk::new(
        &[("File", Role::Other)],
        vec![(
            MenuSource::Opener(reference(0)),
            vec!["Save as".into(), "Delete".into()],
        )],
    );
    let mut shown = Shown::default();
    let result = say_to(&mut desk, &mut shown, "choose Save from the File menu");
    assert_eq!(result.outcome, StepOutcome::Unmatched);
    assert!(
        result.executed_any,
        "the menu was opened, so a retry would act again"
    );
    assert_eq!(
        result.message,
        "Opened \"File\": no item named \"Save\". Nothing was chosen."
    );
    assert!(result.clarification.is_none());
}

#[test]
fn the_log_names_every_control_a_gesture_touches() {
    use crate::activity_log::{Entry, Typed};
    let mut desk = Desk::new(
        &[
            ("File", Role::Other),
            ("Report", Role::Other),
            ("Archive", Role::Other),
        ],
        vec![(MenuSource::Opener(reference(0)), vec!["Save as".into()])],
    );
    #[derive(Default)]
    struct Logged(Vec<(String, String)>);
    impl Presenter for Logged {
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

        fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
            Proceed::Act
        }
        fn step_done(&mut self, clause: &str, report: &Report, typed: &Typed) {
            let entry = Entry::step_after(clause, report, typed);
            self.0.push((entry.action, entry.control));
        }
    }
    let mut logged = Logged::default();
    for command in [
        "drag Report to Archive",
        "choose Save as from the File menu",
    ] {
        execute_command_in_window(
            &mut desk,
            &mut logged,
            command,
            false,
            None,
            None,
            None,
            Duration::from_millis(50),
        );
    }
    assert_eq!(
        logged.0,
        [
            ("drag".to_string(), "Report onto Archive".to_string()),
            ("choose from menu".to_string(), "File > Save as".to_string()),
        ]
    );
}

#[test]
fn a_pause_cancels_a_drag_in_progress() {
    struct Paused;
    impl Presenter for Paused {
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

        fn about_to_act(&mut self, _preview: &Preview) -> Proceed {
            Proceed::Act
        }
        fn paused(&self) -> bool {
            true
        }
    }
    let mut desk = Desk::new(
        &[("Report", Role::Other), ("Archive", Role::Other)],
        Vec::new(),
    );
    let asked = say_to(&mut desk, &mut Shown::default(), "drag Report to Archive");
    let confirmation = asked.confirmation.expect("a drag asks as a move");
    let result = execute_approved_in_window(
        &mut desk,
        &mut Paused,
        &confirmation,
        None,
        Duration::from_millis(50),
    );
    assert_eq!(result.outcome, StepOutcome::Stopped);
    assert!(desk.gestures.log.is_empty(), "nothing was dropped");
}

#[test]
fn a_drag_asks_as_a_move_onto_a_folder_and_as_a_delete_onto_the_recycle_bin() {
    let mut desk = Desk::new(
        &[
            ("Report.txt", Role::Other),
            ("Archive", Role::Other),
            ("Recycle Bin", Role::Other),
        ],
        Vec::new(),
    );
    let asked = say_to(
        &mut desk,
        &mut Shown::default(),
        "drag Report.txt to Archive",
    );
    let question = asked.confirmation.expect("a move asks");
    assert_eq!(
        (question.target.as_str(), question.impact),
        ("Report.txt", Impact::Move)
    );
    assert!(desk.gestures.log.is_empty(), "nothing moves before a yes");
    let result = approve(&mut desk, &question);
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(result.message, "Done: dragged \"Report.txt\".");

    let asked = say_to(
        &mut desk,
        &mut Shown::default(),
        "drag Report.txt to Recycle Bin",
    );
    let question = asked.confirmation.expect("a delete asks");
    assert_eq!(
        (question.target.as_str(), question.impact),
        ("Recycle Bin", Impact::Delete)
    );
    let result = approve(&mut desk, &question);
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified),
        "one yes to the delete is enough"
    );
}

#[test]
fn a_drag_that_moved_nothing_says_it_failed_not_done() {
    let mut desk = Desk::new(
        &[("Report.txt", Role::Other), ("Archive", Role::Other)],
        Vec::new(),
    );
    desk.gestures.effective = false;
    let asked = say_to(
        &mut desk,
        &mut Shown::default(),
        "drag Report.txt to Archive",
    );
    let result = approve(&mut desk, &asked.confirmation.expect("a move asks"));
    assert_eq!(
        result.outcome,
        StepOutcome::ActionFailed(ActionError::Interrupted)
    );
    assert!(!result.message.contains("Done"), "{}", result.message);
}

fn say_to(desk: &mut Desk, shown: &mut Shown, command: &str) -> StepResult {
    execute_command_in_window(
        desk,
        shown,
        command,
        false,
        None,
        None,
        None,
        Duration::from_millis(50),
    )
}

#[test]
fn an_ambiguous_right_click_and_choose_stops_with_the_question_and_is_never_split() {
    let mut desk = Desk::new(
        &[
            ("Notes", Role::Other),
            ("Notes and choose Rename", Role::Other),
            ("Rename", Role::Button),
        ],
        vec![(MenuSource::ContextOf(reference(0)), vec!["Rename".into()])],
    );
    let result = say_to(
        &mut desk,
        &mut Shown::default(),
        "right-click Notes and choose Rename",
    );
    assert_eq!(result.outcome, StepOutcome::Ambiguous);
    assert!(
        desk.executed.is_empty(),
        "the window's Rename button is untouched"
    );
    assert!(desk.gestures.log.is_empty(), "nothing was right-clicked");
}

fn report_desk(names: &[&str], identities: &[i32]) -> Desk {
    let controls: Vec<_> = names.iter().map(|name| (*name, Role::Other)).collect();
    let report = names.iter().position(|name| *name == "Report").unwrap();
    let mut desk = Desk::new(
        &controls,
        vec![(
            MenuSource::ContextOf(reference(report as u64)),
            vec!["Rename".into(), "Delete".into()],
        )],
    );
    desk.identities = identities.iter().map(|id| vec![42, *id]).collect();
    desk
}

#[test]
fn an_approval_is_for_that_control_not_another_with_the_same_name_and_role() {
    let mut desk = report_desk(&["Report", "Notes"], &[1, 2]);
    let result = say_to(
        &mut desk,
        &mut Shown::default(),
        "choose Delete from the context menu of Report",
    );
    let confirmation = result.confirmation.expect("Delete asks");

    let mut replaced = report_desk(&["Notes", "Report"], &[2, 3]);
    let result = approve(&mut replaced, &confirmation);
    assert_eq!(
        result.outcome,
        StepOutcome::ActionFailed(ActionError::StaleTarget)
    );
    assert!(
        replaced.gestures.log.is_empty(),
        "the new Report's menu never opened"
    );

    let mut moved = report_desk(&["Notes", "Report"], &[2, 1]);
    let result = approve(&mut moved, &confirmation);
    assert_eq!(
        result.outcome,
        StepOutcome::Completed(Verification::Verified),
        "the same control, moved, keeps its approval"
    );
    assert_eq!(moved.chose(), ["Delete"]);
}

/// Run `command` in `scope` in preview, or the step `approved` names when given. A
/// second thread plays the user and answers each step shown with the next pick (`true`
/// is Go, `false` Skip), then presses Stop. Returns the result and the activity log.
fn run_gesture_in_preview(
    scope: &mut dyn Scope,
    command: &str,
    approved: Option<&ConfirmationDetail>,
    picks: Vec<bool>,
) -> (StepResult, String) {
    use crate::{
        activity_log::ActivityLog,
        safety_controls::{GuardedPresenter, TaskControls},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let path = std::env::temp_dir()
        .join(format!(
            "howlpc-gesture-preview-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ))
        .join("activity.log");
    let controls = Arc::new(TaskControls::new(ActivityLog::new(Some(path.clone()))));
    let done = Arc::new(AtomicBool::new(false));
    let user = {
        let (controls, done) = (controls.clone(), done.clone());
        std::thread::spawn(move || {
            let mut picks = picks.into_iter();
            while !done.load(Ordering::SeqCst) {
                if controls.step.is_waiting() {
                    match picks.next() {
                        Some(go) => assert!(controls.step.answer(go)),
                        None => done.store(true, Ordering::SeqCst),
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    };
    let stopped = || done.load(Ordering::SeqCst);
    let mut presenter = GuardedPresenter {
        show: &|_| {},
        stopped: &stopped,
        controls: &controls,
        dwell: Duration::from_millis(5),
        poll: Duration::from_millis(2),
        preview: Some(Duration::from_secs(5)),
    };
    let timeout = Duration::from_millis(50);
    let result = match approved {
        Some(confirmed) => {
            execute_approved_in_window(scope, &mut presenter, confirmed, None, timeout)
        }
        None => execute_command_in_window(
            scope,
            &mut presenter,
            command,
            false,
            None,
            None,
            None,
            timeout,
        ),
    };
    done.store(true, Ordering::SeqCst);
    user.join().unwrap();
    let log = std::fs::read_to_string(&path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    (result, log)
}

#[test]
fn a_menu_item_skipped_after_its_menu_opened_says_the_menu_opened() {
    let mut window = Window::new();
    let (result, log) = run_gesture_in_preview(
        &mut window,
        "choose Save as from the File menu",
        None,
        vec![true, false],
    );
    let steps = window.gestures.log.clone();
    assert_eq!(
        steps,
        [
            FixtureStep::Opened(MenuSource::Opener(reference(0))),
            FixtureStep::Closed
        ]
    );
    assert_eq!(result.outcome, StepOutcome::Skipped);
    assert!(result.executed_any);
    assert_eq!(
        result.message,
        "Opened \"File\", then skipped \"Save as\". Nothing was chosen."
    );
    assert!(
        log.contains("result: menu opened, then skipped by you in preview; nothing was chosen"),
        "{log}"
    );
    assert!(!log.contains("nothing was run"), "{log}");
}

#[test]
fn a_menu_skipped_at_its_opener_says_nothing_was_run() {
    let mut window = Window::new();
    let (result, log) = run_gesture_in_preview(
        &mut window,
        "choose Save as from the File menu",
        None,
        vec![false],
    );
    let steps = window.gestures.log.clone();
    assert!(steps.is_empty(), "{steps:?}");
    assert_eq!(result.outcome, StepOutcome::Skipped);
    assert!(!result.executed_any);
    assert_eq!(result.message, "Skipped \"File\". Nothing was run.");
    assert!(
        log.contains("result: skipped by you in preview, nothing was run"),
        "{log}"
    );
}

#[test]
fn a_drag_skipped_at_its_destination_after_go_on_its_source_ran_nothing() {
    let mut desk = Desk::new(&[("Report", Role::Other), ("Archive", Role::Other)], vec![]);
    let (asked, _) = run_gesture_in_preview(&mut desk, "drag Report to Archive", None, vec![]);
    let detail = asked
        .confirmation
        .expect("a drag asks as a move before any Go");
    assert_eq!(detail.impact, Impact::Move);
    assert!(desk.gestures.log.is_empty(), "{:?}", desk.gestures.log);
    let (result, log) = run_gesture_in_preview(&mut desk, "", Some(&detail), vec![true, false]);
    assert!(desk.gestures.log.is_empty(), "{:?}", desk.gestures.log);
    assert_eq!(result.outcome, StepOutcome::Skipped);
    assert!(!result.executed_any);
    assert!(
        result.message.ends_with("Nothing was run."),
        "{}",
        result.message
    );
    assert!(
        log.contains("result: skipped by you in preview, nothing was run"),
        "{log}"
    );
    assert!(!log.contains("menu opened"), "{log}");
}

#[test]
fn an_approved_menu_item_skipped_after_its_menu_opened_names_the_menu() {
    let mut window = Window::new();
    let (asked, _) = run_gesture_in_preview(
        &mut window,
        "choose Delete from the File menu",
        None,
        vec![true],
    );
    let detail = asked.confirmation.expect("the tray asks about Delete");
    let (result, _) = run_gesture_in_preview(&mut window, "", Some(&detail), vec![true, false]);
    assert!(
        !window
            .gestures
            .log
            .iter()
            .any(|step| matches!(step, FixtureStep::Chose(_)))
    );
    assert_eq!(result.outcome, StepOutcome::Skipped);
    assert_eq!(
        result.message,
        "Opened \"File\", then skipped \"Delete\". Nothing was chosen."
    );
}
