//! Gestures and menus through the shared instruction loop: the loop resolves gesture
//! wording before the grammar, checks every control as a click, outlines it, honours
//! the stop and reports the gesture's own effect check.

use howlpc::{
    actions::{
        contract::{Action, ActionError, Receipt, Route},
        gesture::{Click, FixtureGestures, FixtureStep, GestureExecutor, MenuSource},
    },
    commands::Grammar,
    core::contract::{
        InstructionLoop, NoOperator, Operator, Planned, Proceed, Report, Scope, Settings,
        SplitScope, Stage, Step, StepOutcome,
    },
    safety::{FixedPolicy, contract::Impact},
    uia::{
        FixtureUi,
        contract::{
            Bounds, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents, UiReader,
        },
    },
    verification::{EventVerifier, contract::Verification},
};
use std::{cell::Cell, time::Duration};

fn window() -> Snapshot {
    let names = [
        ("File", Role::Other),
        ("Report.txt", Role::Other),
        ("Archive", Role::Other),
        ("Delete", Role::Button),
    ];
    Snapshot {
        version: 3,
        quality: TreeQuality::Usable,
        elements: names
            .iter()
            .enumerate()
            .map(|(id, (name, role))| Element {
                reference: ElementRef {
                    snapshot: 3,
                    id: id as u64,
                },
                role: *role,
                name: (*name).into(),
            })
            .collect(),
    }
}

fn reference(id: u64) -> ElementRef {
    ElementRef { snapshot: 3, id }
}

/// A window whose element actions are unused and whose gestures run in memory.
struct GestureWindow {
    ui: FixtureUi,
    gestures: FixtureGestures,
}

impl GestureWindow {
    fn new() -> Self {
        let snapshot = window();
        Self {
            ui: FixtureUi::new(snapshot.clone(), []),
            gestures: FixtureGestures::new(
                snapshot,
                vec![
                    (
                        MenuSource::Opener(reference(0)),
                        vec!["Save as".into(), "Delete".into()],
                    ),
                    (
                        MenuSource::ContextOf(reference(1)),
                        vec!["Rename".into(), "Remove".into()],
                    ),
                ],
            ),
        }
    }
}

/// Where the File menu's opener is on screen; nothing else has bounds.
const FILE_BOUNDS: Bounds = Bounds {
    left: 10,
    top: 10,
    right: 50,
    bottom: 30,
};

impl UiReader for GestureWindow {
    fn snapshot(&mut self) -> Snapshot {
        self.ui.snapshot()
    }

    fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
        (element == reference(0)).then_some(FILE_BOUNDS)
    }
}

impl UiEvents for GestureWindow {
    fn discard_pending(&mut self) {
        self.ui.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.ui.next_event(timeout)
    }
}

impl Scope for GestureWindow {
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

/// Approves or refuses every question, records what was shown, and can stop.
#[derive(Default)]
struct Person {
    approve: bool,
    asked: Vec<(String, Impact)>,
    outlined: Vec<String>,
    stages: Vec<Stage>,
    stop: Cell<bool>,
}

impl Operator for Person {
    fn confirm(&mut self, planned: &Planned<'_>) -> bool {
        assert!(planned.gesture.is_some(), "a gesture's question names it");
        self.asked
            .push((planned.target.name.clone(), planned.impact));
        self.approve
    }

    fn about_to_act(&mut self, planned: &Planned<'_>) -> Proceed {
        self.outlined.push(planned.target.name.clone());
        Proceed::Act
    }

    fn stage(&mut self, stage: Stage) {
        self.stages.push(stage);
    }

    fn stopped(&self) -> bool {
        self.stop.get()
    }
}

fn run(scope: &mut dyn Scope, operator: &mut dyn Operator, command: &str) -> Report {
    run_on_route(scope, operator, command, Route::ForegroundAllowed)
}

fn run_on_route(
    scope: &mut dyn Scope,
    operator: &mut dyn Operator,
    command: &str,
    route: Route,
) -> Report {
    InstructionLoop {
        scope,
        safety: &FixedPolicy,
        verifier: &mut EventVerifier,
        operator,
        settings: Settings {
            route,
            confirm_live: false,
            timeout: Duration::from_millis(50),
        },
    }
    .run(Step::command(command, &Grammar))
}

#[test]
fn a_right_click_runs_through_the_loop_with_outline_and_effect_check() {
    let mut window = GestureWindow::new();
    let mut person = Person::default();
    let report = run(&mut window, &mut person, "right-click Report.txt");
    assert_eq!(
        report.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(person.outlined, ["Report.txt"]);
    assert_eq!(
        person.stages,
        [
            Stage::Resolved,
            Stage::Outlined,
            Stage::Acted,
            Stage::Verified(Verification::Verified)
        ]
    );
    assert_eq!(
        window.gestures.log,
        [FixtureStep::Clicked(reference(1), Click::Right)]
    );
}

#[test]
fn a_right_click_on_delete_asks_and_nothing_runs_without_a_yes() {
    let mut window = GestureWindow::new();
    let report = run(&mut window, &mut NoOperator, "right-click Delete");
    assert_eq!(
        report.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete)
    );
    assert!(window.gestures.log.is_empty());

    let mut person = Person {
        approve: true,
        ..Person::default()
    };
    let report = run(&mut window, &mut person, "double-click Delete");
    assert_eq!(
        report.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert!(report.approved);
    assert_eq!(person.asked, [("Delete".to_string(), Impact::Delete)]);
}

#[test]
fn a_menu_item_named_delete_asks_and_a_no_closes_the_menu() {
    let mut window = GestureWindow::new();
    let mut person = Person::default();
    let report = run(&mut window, &mut person, "choose Delete from the File menu");
    assert_eq!(
        report.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete)
    );
    assert_eq!(
        report.target.map(|target| target.name).as_deref(),
        Some("Delete")
    );
    assert_eq!(person.asked, [("Delete".to_string(), Impact::Delete)]);
    assert_eq!(
        window.gestures.log,
        [
            FixtureStep::Opened(MenuSource::Opener(reference(0))),
            FixtureStep::Closed
        ]
    );

    let report = run(&mut window, &mut person, "choose Save from the File menu");
    assert_eq!(report.outcome, StepOutcome::Unmatched);
    assert!(
        !window
            .gestures
            .log
            .iter()
            .any(|step| matches!(step, FixtureStep::Chose(_)))
    );

    let mut person = Person::default();
    let report = run(
        &mut window,
        &mut person,
        "choose Save as from the File menu",
    );
    assert_eq!(
        report.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(person.outlined, ["File", "Save as"]);
    assert_eq!(
        window.gestures.log.last(),
        Some(&FixtureStep::Chose("Save as".into()))
    );
}

#[test]
fn a_drag_is_outlined_end_to_end_and_a_stop_runs_nothing() {
    let mut window = GestureWindow::new();
    let mut person = Person {
        approve: true,
        ..Person::default()
    };
    let report = run(&mut window, &mut person, "drag Report.txt to Archive");
    assert_eq!(
        report.outcome,
        StepOutcome::Completed(Verification::Verified)
    );
    assert_eq!(person.outlined, ["Report.txt", "Archive"]);

    window.gestures.log.clear();
    let person = Person {
        approve: true,
        ..Person::default()
    };
    person.stop.set(true);
    let mut person = person;
    let report = run(&mut window, &mut person, "drag Report.txt to Archive");
    assert_eq!(report.outcome, StepOutcome::Stopped);
    assert!(window.gestures.log.is_empty());
}

#[test]
fn an_unconfirmed_effect_is_reported_as_unknown() {
    let mut window = GestureWindow::new();
    window.gestures.effective = false;
    let report = run(
        &mut window,
        &mut Person::default(),
        "double-click Report.txt",
    );
    assert_eq!(
        report.outcome,
        StepOutcome::Completed(Verification::Unknown)
    );
}

#[test]
fn a_drag_that_moved_nothing_fails_and_is_never_done() {
    let mut window = GestureWindow::new();
    window.gestures.effective = false;
    let mut person = Person {
        approve: true,
        ..Person::default()
    };
    let report = run(&mut window, &mut person, "drag Report.txt to Archive");
    assert_eq!(person.asked, [("Report.txt".to_string(), Impact::Move)]);
    assert_eq!(
        report.outcome,
        StepOutcome::ActionFailed(ActionError::Interrupted)
    );
}

#[test]
fn a_scope_without_gestures_fails_the_step_instead_of_clicking() {
    let snapshot = window();
    let mut ui = FixtureUi::new(snapshot.clone(), []);
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = howlpc::actions::FixtureExecutor::new(snapshot, events.event_sink());
    let mut scope = SplitScope {
        reader: &mut ui,
        events: &mut events,
        actions: &mut actions,
    };
    let report = run(&mut scope, &mut Person::default(), "right-click Report.txt");
    assert_eq!(
        report.outcome,
        StepOutcome::ActionFailed(ActionError::Unavailable)
    );
}

#[test]
fn a_gesture_follows_the_route_for_the_foreground() {
    let mut window = GestureWindow::new();
    run_on_route(
        &mut window,
        &mut Person::default(),
        "right-click Report.txt",
        Route::BackgroundOnly,
    );
    assert_eq!(
        window.gestures.foreground_allowed,
        Some(false),
        "a background-only run may use UI Automation patterns only"
    );
    run(
        &mut window,
        &mut Person::default(),
        "right-click Report.txt",
    );
    assert_eq!(window.gestures.foreground_allowed, Some(true));
}

#[test]
fn a_menu_item_question_points_at_the_opener_not_the_closed_menu() {
    let mut window = GestureWindow::new();
    let report = run(
        &mut window,
        &mut NoOperator,
        "choose Delete from the File menu",
    );
    assert_eq!(
        report.outcome,
        StepOutcome::NeedsConfirmation(Impact::Delete)
    );
    assert_eq!(
        report.target.map(|target| target.name).as_deref(),
        Some("Delete")
    );
    assert_eq!(report.bounds, Some(FILE_BOUNDS));
}
