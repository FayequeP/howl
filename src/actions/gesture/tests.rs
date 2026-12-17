use super::*;
use crate::safety::{FixedPolicy, secret_field::PasswordRefused};
use std::cell::Cell;

fn snapshot(names: &[(&str, Role)]) -> Snapshot {
    Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: names
            .iter()
            .enumerate()
            .map(|(id, (name, role))| Element {
                reference: ElementRef {
                    snapshot: 7,
                    id: id as u64,
                },
                role: *role,
                name: (*name).into(),
            })
            .collect(),
    }
}

fn find(snapshot: &Snapshot, name: &str) -> ElementRef {
    snapshot
        .elements
        .iter()
        .find(|element| element.name == name)
        .unwrap()
        .reference
}

struct Run {
    asked: Vec<(Impact, String)>,
    result: Result<GestureReport, GestureStop>,
}

#[derive(Default)]
struct Asker {
    approve: bool,
    asked: Vec<(Impact, String)>,
    outlined: Vec<String>,
    /// Refuse to outline (the user stopped) after this many outlines.
    outline_limit: Option<usize>,
    stop_checks: Cell<usize>,
    /// Report a stop once `stopped` was asked this many times.
    stop_after: Option<usize>,
    /// The user touched the mouse or keyboard.
    paused: bool,
}

impl GestureOperator for Asker {
    fn confirm(&mut self, _: &Element, impact: Impact, what: &str, _: Option<Bounds>) -> bool {
        self.asked.push((impact, what.to_owned()));
        self.approve
    }

    fn about_to_act(&mut self, target: &Element, _: &str, _: Option<Bounds>) -> bool {
        if self.outline_limit == Some(self.outlined.len()) {
            return false;
        }
        self.outlined.push(target.name.clone());
        true
    }

    fn stopped(&self) -> bool {
        self.stop_checks.set(self.stop_checks.get() + 1);
        self.stop_after
            .is_some_and(|after| self.stop_checks.get() > after)
    }
    fn paused(&self) -> bool {
        self.paused
    }
}

fn run_with(
    executor: &mut FixtureGestures,
    snapshot: &Snapshot,
    gesture: &Gesture,
    approve: bool,
) -> Run {
    let mut asker = Asker {
        approve,
        ..Asker::default()
    };
    let result = run(
        executor,
        snapshot,
        gesture,
        Guard {
            gate: &FixedPolicy,
            require_confirmation: false,
            operator: &mut asker,
        },
    );
    Run {
        asked: asker.asked,
        result,
    }
}

/// The decision the dispatcher gives a plain click on `target`.
fn click_decision(snapshot: &Snapshot, target: ElementRef) -> Decision {
    let (proposal, _) = assess_resolved_target(
        snapshot,
        Proposal {
            action: Action {
                target,
                operation: Operation::Invoke,
            },
            impact: Impact::Routine,
        },
        false,
    )
    .unwrap();
    FixedPolicy.assess(&proposal)
}

fn file_window() -> Snapshot {
    snapshot(&[
        ("File", Role::Other),
        ("Notes", Role::Other),
        ("Delete", Role::Button),
        ("Archive", Role::Other),
        ("Size", Role::Other),
    ])
}

#[test]
fn every_click_kind_on_a_delete_control_asks_and_a_no_does_nothing() {
    let window = file_window();
    let delete = find(&window, "Delete");
    for click in [Click::Left, Click::Right, Click::Double] {
        let mut executor = FixtureGestures::new(window.clone(), Vec::new());
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Click {
                target: delete,
                click,
            },
            false,
        );
        assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));
        assert_eq!(run.asked.len(), 1, "{click:?}");
        assert!(executor.log.is_empty(), "{click:?}");
    }
}

#[test]
fn each_gesture_gets_the_decision_a_click_on_each_touched_control_gets() {
    let windows = [
        file_window(),
        snapshot(&[
            ("These files will be permanently deleted", Role::Other),
            ("OK", Role::Button),
            ("Cancel", Role::Button),
        ]),
        snapshot(&[
            ("Total $4.99", Role::Other),
            ("Continue", Role::Button),
            ("Pay now", Role::Button),
            ("Send", Role::Button),
            ("Run as administrator", Role::Other),
        ]),
    ];
    for window in &windows {
        for element in &window.elements {
            let target = element.reference;
            let expected = click_decision(window, target);
            let menu = MenuSource::ContextOf(target);
            for gesture in [
                Gesture::Click {
                    target,
                    click: Click::Right,
                },
                Gesture::Click {
                    target,
                    click: Click::Double,
                },
                Gesture::OpenMenu(MenuSource::Opener(target)),
                Gesture::OpenMenu(menu),
            ] {
                let mut executor =
                    FixtureGestures::new(window.clone(), vec![(menu, vec!["Copy".into()])]);
                let run = run_with(&mut executor, window, &gesture, false);
                let got = match (&run.result, run.asked.as_slice()) {
                    (Err(GestureStop::Blocked), []) => Decision::Block,
                    (Err(GestureStop::Declined(impact)), [(asked, _)]) if asked == impact => {
                        Decision::Confirm(*impact)
                    }
                    (_, []) => Decision::Allow,
                    other => panic!("unexpected {other:?}"),
                };
                assert_eq!(got, expected, "{} {gesture:?}", element.name);
            }
        }
    }
}

#[test]
fn a_drag_asks_for_the_gravest_end_and_blocks_on_either() {
    let window = snapshot(&[
        ("Report.txt", Role::Other),
        ("Delete", Role::Button),
        ("Run as administrator", Role::Button),
        ("Archive", Role::Other),
    ]);
    let report = find(&window, "Report.txt");
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: report,
            to: find(&window, "Delete"),
        },
        false,
    );
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));
    assert_eq!(run.asked, [(Impact::Delete, "drop onto 'Delete'".into())]);
    assert!(executor.log.is_empty());

    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: report,
            to: find(&window, "Run as administrator"),
        },
        true,
    );
    assert_eq!(run.result, Err(GestureStop::Blocked));
    assert!(executor.log.is_empty());

    let archive = find(&window, "Archive");
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: report,
            to: archive,
        },
        true,
    );
    assert_eq!(run.result.unwrap().verification(), Verification::Verified);
    assert_eq!(run.asked, [(Impact::Move, "move 'Report.txt'".into())]);
    assert_eq!(executor.log, [FixtureStep::Dragged(report, archive)]);
}

#[test]
fn a_drag_asks_once_as_a_move_unless_an_end_asks_as_something_graver() {
    let window = snapshot(&[
        ("Report.txt", Role::Other),
        ("Archive", Role::Other),
        ("Recycle Bin", Role::Other),
    ]);
    let report = find(&window, "Report.txt");
    let drag = |to| Gesture::Drag {
        from: report,
        to: find(&window, to),
    };
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());

    let run = run_with(&mut executor, &window, &drag("Archive"), false);
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Move)));
    assert_eq!(run.asked, [(Impact::Move, "move 'Report.txt'".into())]);

    let run = run_with(&mut executor, &window, &drag("Recycle Bin"), false);
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));
    assert_eq!(
        run.asked,
        [(Impact::Delete, "drop onto 'Recycle Bin'".into())]
    );

    let run = run_with(&mut executor, &window, &drag("Recycle Bin"), true);
    assert!(run.result.is_ok());
    assert_eq!(
        run.asked.len(),
        1,
        "one question for a delete: {:?}",
        run.asked
    );
    assert!(executor.log.len() == 1, "nothing ran before a yes");
}

#[test]
fn a_drop_onto_a_bin_asks_as_a_delete_whatever_else_its_name_says() {
    for (bin, other) in [
        ("Send to Recycle Bin", Impact::Send),
        ("Trash - install and updates", Impact::Install),
    ] {
        let window = snapshot(&[("Report.txt", Role::Other), (bin, Role::Other)]);
        let mut executor = FixtureGestures::new(window.clone(), Vec::new());
        let gesture = Gesture::Drag {
            from: find(&window, "Report.txt"),
            to: find(&window, bin),
        };
        let run = run_with(&mut executor, &window, &gesture, true);
        let impacts: Vec<Impact> = run.asked.iter().map(|(impact, _)| *impact).collect();
        assert_eq!(impacts, [other, Impact::Delete], "{bin}: {:?}", run.asked);
        assert!(run.result.is_ok());
    }
}

fn file_menu(window: &Snapshot, items: &[&str]) -> (MenuSource, FixtureGestures) {
    let menu = MenuSource::Opener(find(window, "File"));
    let executor = FixtureGestures::new(
        window.clone(),
        vec![(menu, items.iter().map(|&item| item.into()).collect())],
    );
    (menu, executor)
}

#[test]
fn a_menu_item_named_delete_asks_and_a_no_closes_the_menu_without_choosing() {
    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["New", "Save &as...", "Delete"]);
    let gesture = Gesture::Choose {
        menu,
        item: "Delete".into(),
    };
    let run = run_with(&mut executor, &window, &gesture, false);
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));
    assert_eq!(run.asked, [(Impact::Delete, "choose 'Delete'".into())]);
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );

    executor.log.clear();
    let run = run_with(&mut executor, &window, &gesture, true);
    assert_eq!(run.result.unwrap().expected, Effect::ItemChosen);
    assert_eq!(
        executor.log,
        [
            FixtureStep::Opened(menu),
            FixtureStep::Chose("Delete".into())
        ]
    );
}

#[test]
fn a_routine_menu_item_is_chosen_by_its_exact_name() {
    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["New", "Save &as...", "Save"]);
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "save as".into(),
        },
        false,
    );
    let report = run.result.unwrap();
    assert_eq!(report.verification(), Verification::Verified);
    assert!(run.asked.is_empty());
    assert_eq!(
        executor.log,
        [
            FixtureStep::Opened(menu),
            FixtureStep::Chose("Save &as...".into())
        ]
    );
}

#[test]
fn a_menu_never_picks_an_item_the_user_did_not_name() {
    let window = file_window();
    for (item, items, expected) in [
        (
            "Sav",
            &["Save", "Save as"][..],
            GestureStop::NoSuchItem {
                offered: vec!["Save".into(), "Save as".into()],
            },
        ),
        (
            "Save as copy",
            &["Save", "Save as"][..],
            GestureStop::NoSuchItem {
                offered: vec!["Save".into(), "Save as".into()],
            },
        ),
        (
            "Export",
            &["Export", "&Export"][..],
            GestureStop::AmbiguousItem,
        ),
        (
            "",
            &["Save"][..],
            GestureStop::NoSuchItem {
                offered: vec!["Save".into()],
            },
        ),
    ] {
        let (menu, mut executor) = file_menu(&window, items);
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Choose {
                menu,
                item: item.into(),
            },
            true,
        );
        assert_eq!(run.result, Err(expected), "{item:?}");
        assert_eq!(
            executor.log,
            [FixtureStep::Opened(menu), FixtureStep::Closed],
            "{item:?}"
        );
    }
}

#[test]
fn a_context_menu_and_a_combo_box_choose_through_the_same_checks() {
    let window = file_window();
    let notes = MenuSource::ContextOf(find(&window, "Notes"));
    let size = MenuSource::Opener(find(&window, "Size"));
    let mut executor = FixtureGestures::new(
        window.clone(),
        vec![
            (notes, vec!["Rename".into(), "Remove".into()]),
            (size, vec!["Small".into(), "Large".into()]),
        ],
    );
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: notes,
            item: "Remove".into(),
        },
        false,
    );
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: size,
            item: "Large".into(),
        },
        false,
    );
    assert!(run.result.is_ok());
    assert_eq!(
        executor.log,
        [
            FixtureStep::Opened(notes),
            FixtureStep::Closed,
            FixtureStep::Opened(size),
            FixtureStep::Chose("Large".into()),
        ]
    );
}

#[test]
fn a_stop_between_opening_and_choosing_closes_the_menu() {
    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["Save"]);
    let mut asker = Asker {
        outline_limit: Some(1),
        ..Asker::default()
    };
    let result = run(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "Save".into(),
        },
        Guard {
            gate: &FixedPolicy,
            require_confirmation: false,
            operator: &mut asker,
        },
    );
    assert_eq!(result, Err(GestureStop::Failed(GestureError::Stopped)));
    assert_eq!(asker.outlined, ["File"]);
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );
}

fn guard(asker: &mut Asker) -> Guard<'_> {
    Guard {
        gate: &FixedPolicy,
        require_confirmation: false,
        operator: asker,
    }
}

#[test]
fn each_control_is_outlined_before_it_is_acted_on_and_a_stop_acts_on_nothing() {
    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["Save as"]);
    let mut asker = Asker::default();
    let gesture = Gesture::Choose {
        menu,
        item: "Save as".into(),
    };
    assert!(run(&mut executor, &window, &gesture, guard(&mut asker)).is_ok());
    assert_eq!(asker.outlined, ["File", "Save as"]);

    let notes = find(&window, "Notes");
    let archive = find(&window, "Archive");
    let mut asker = Asker {
        approve: true,
        ..Asker::default()
    };
    let drag = Gesture::Drag {
        from: notes,
        to: archive,
    };
    assert!(run(&mut executor, &window, &drag, guard(&mut asker)).is_ok());
    assert_eq!(asker.outlined, ["Notes", "Archive"]);

    executor.log.clear();
    let mut asker = Asker {
        stop_after: Some(0),
        ..Asker::default()
    };
    let result = run(
        &mut executor,
        &window,
        &Gesture::Click {
            target: notes,
            click: Click::Double,
        },
        guard(&mut asker),
    );
    assert_eq!(result, Err(GestureStop::Failed(GestureError::Stopped)));
    assert!(asker.outlined.is_empty());
    assert!(executor.log.is_empty());
}

#[test]
fn stale_targets_and_unproven_effects_are_reported_honestly() {
    let window = file_window();
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    let stale = ElementRef { snapshot: 6, id: 0 };
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Click {
            target: stale,
            click: Click::Double,
        },
        true,
    );
    assert_eq!(
        run.result,
        Err(GestureStop::Failed(GestureError::StaleTarget))
    );

    executor.effective = false;
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Click {
            target: find(&window, "Notes"),
            click: Click::Double,
        },
        true,
    );
    assert_eq!(run.result.unwrap().verification(), Verification::Unknown);
}

#[test]
fn a_real_executor_asks_before_every_gesture_as_it_does_before_a_click() {
    let window = file_window();
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    let mut asker = Asker::default();
    let result = run(
        &mut executor,
        &window,
        &Gesture::Click {
            target: find(&window, "Notes"),
            click: Click::Right,
        },
        Guard {
            gate: &FixedPolicy,
            require_confirmation: true,
            operator: &mut asker,
        },
    );
    assert_eq!(result, Err(GestureStop::Declined(Impact::Unknown)));
    assert_eq!(
        asker.asked,
        [(Impact::Unknown, "right-click 'Notes'".into())]
    );
}

#[test]
fn a_menu_item_is_assessed_in_its_window_and_not_by_the_other_items() {
    let charged = snapshot(&[
        ("Your card will be charged $20 every month", Role::Other),
        ("Plan", Role::Other),
        ("Cancel", Role::Button),
    ]);
    let (menu, mut executor) = {
        let menu = MenuSource::Opener(find(&charged, "Plan"));
        let executor = FixtureGestures::new(
            charged.clone(),
            vec![(menu, vec!["Continue".into(), "Back".into()])],
        );
        (menu, executor)
    };
    let run = run_with(
        &mut executor,
        &charged,
        &Gesture::Choose {
            menu,
            item: "Continue".into(),
        },
        false,
    );
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Pay)));
    assert_eq!(run.asked, [(Impact::Pay, "choose 'Continue'".into())]);
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );

    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["OK", "Delete"]);
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "OK".into(),
        },
        false,
    );
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert!(run.asked.is_empty(), "OK is not the Delete item next to it");
}

#[test]
fn wording_around_an_item_name_counts_only_when_no_item_has_the_name_as_given() {
    let window = file_window();
    for (item, items, chosen) in [
        (
            "Run command",
            &["Run", "Run command"][..],
            Ok("Run command"),
        ),
        ("New Item", &["New", "New Item"][..], Ok("New Item")),
        ("Run command", &["Run", "Open"][..], Ok("Run")),
        ("the Bold item", &["Bold", "Italic"][..], Ok("Bold")),
        (
            "the Bold item",
            &["Bold", "the Bold"][..],
            Err(GestureStop::AmbiguousItem),
        ),
    ] {
        let (menu, mut executor) = file_menu(&window, items);
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Choose {
                menu,
                item: item.into(),
            },
            true,
        );
        match chosen {
            Ok(name) => {
                assert!(run.result.is_ok(), "{item:?}");
                assert_eq!(
                    executor.log.last(),
                    Some(&FixtureStep::Chose(name.into())),
                    "{item:?}"
                );
            }
            Err(stop) => {
                assert_eq!(run.result, Err(stop), "{item:?}");
                assert_eq!(executor.log.last(), Some(&FixtureStep::Closed));
            }
        }
    }
}

#[test]
fn pasting_or_dropping_into_a_password_field_is_refused() {
    let window = snapshot(&[
        ("Edit", Role::Other),
        ("Password", Role::Edit),
        ("User name", Role::Edit),
        ("Report.txt", Role::Other),
    ]);
    let password = find(&window, "Password");
    let user = find(&window, "User name");
    let edit = MenuSource::Opener(find(&window, "Edit"));
    let menus = vec![
        (
            MenuSource::ContextOf(password),
            vec!["Paste".into(), "Copy".into()],
        ),
        (MenuSource::ContextOf(user), vec!["Paste".into()]),
        (
            edit,
            vec!["Paste as plain text".into(), "Select all".into()],
        ),
    ];
    let refused = Err(GestureStop::PasswordField(PasswordRefused));

    let mut executor = FixtureGestures::new(window.clone(), menus.clone());
    executor.password_fields = vec![Field::Control(password)];
    let paste = |menu| Gesture::Choose {
        menu,
        item: "Paste".into(),
    };
    let run = run_with(
        &mut executor,
        &window,
        &paste(MenuSource::ContextOf(password)),
        true,
    );
    assert_eq!(run.result, refused);
    assert!(
        !executor
            .log
            .iter()
            .any(|step| matches!(step, FixtureStep::Chose(_)))
    );
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: MenuSource::ContextOf(password),
            item: "Copy".into(),
        },
        true,
    );
    assert!(run.result.is_ok(), "copying does not put text in");
    let run = run_with(
        &mut executor,
        &window,
        &paste(MenuSource::ContextOf(user)),
        true,
    );
    assert!(run.result.is_ok());
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: find(&window, "Report.txt"),
            to: password,
        },
        true,
    );
    assert_eq!(run.result, refused);
    assert!(
        !executor
            .log
            .iter()
            .any(|step| matches!(step, FixtureStep::Dragged(..)))
    );

    let mut executor = FixtureGestures::new(window.clone(), menus);
    executor.password_fields = vec![Field::Focused];
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: edit,
            item: "Paste as plain text".into(),
        },
        true,
    );
    assert_eq!(run.result, refused);
    assert!(executor.log.is_empty(), "refused before the menu opens");
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: edit,
            item: "Select all".into(),
        },
        true,
    );
    assert!(run.result.is_ok());
}

#[test]
fn only_items_that_put_text_in_count_as_typing() {
    for name in [
        "Paste",
        "&Paste\tCtrl+V",
        "Paste and Match Style",
        "Insert emoji",
        "AutoFill",
    ] {
        assert!(puts_text(name), "{name}");
    }
    for name in [
        "Copy",
        "Cut",
        "Select all",
        "Delete",
        "Undo",
        "Show password",
    ] {
        assert!(!puts_text(name), "{name}");
    }
}

#[test]
fn a_paste_is_refused_when_the_focused_control_cannot_be_identified() {
    let window = snapshot(&[("Edit", Role::Other), ("Password", Role::Edit)]);
    let edit = MenuSource::Opener(find(&window, "Edit"));
    let mut executor = FixtureGestures::new(
        window.clone(),
        vec![(edit, vec!["Paste".into(), "Insert".into(), "Find".into()])],
    );
    executor.unreadable_fields = vec![Field::Focused];
    for item in ["Paste", "the Insert item"] {
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Choose {
                menu: edit,
                item: item.into(),
            },
            true,
        );
        assert_eq!(
            run.result,
            Err(GestureStop::PasswordField(PasswordRefused)),
            "{item}"
        );
        assert!(
            executor.log.is_empty(),
            "{item}: refused before the menu opens"
        );
    }

    executor.password_reads.clear();
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: edit,
            item: "Find".into(),
        },
        true,
    );
    assert!(run.result.is_ok());
    assert!(
        executor.password_reads.is_empty(),
        "focus is read only for an item that puts text in"
    );
}

fn run_as(
    executor: &mut FixtureGestures,
    snapshot: &Snapshot,
    gesture: &Gesture,
    asker: &mut Asker,
) -> Result<GestureReport, GestureStop> {
    run(
        executor,
        snapshot,
        gesture,
        Guard {
            gate: &FixedPolicy,
            require_confirmation: false,
            operator: asker,
        },
    )
}

#[test]
fn a_drop_destination_is_checked_for_a_password_again_just_before_the_drag() {
    let window = snapshot(&[("Report.txt", Role::Other), ("User name", Role::Edit)]);
    let user = find(&window, "User name");
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    executor.password_after_reads = Some((1, Field::Control(user)));
    let run = run_with(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: find(&window, "Report.txt"),
            to: user,
        },
        true,
    );
    assert_eq!(run.result, Err(GestureStop::PasswordField(PasswordRefused)));
    assert_eq!(
        executor.password_reads,
        [Field::Control(user), Field::Control(user)],
        "read before the outlines and again after them"
    );
    assert!(executor.log.is_empty());
}

#[test]
fn a_paste_receiver_is_checked_again_just_before_the_menu_opens() {
    let window = snapshot(&[("Edit", Role::Other)]);
    let edit = MenuSource::Opener(find(&window, "Edit"));
    let mut executor = FixtureGestures::new(window.clone(), vec![(edit, vec!["Paste".into()])]);
    executor.password_after_reads = Some((1, Field::Focused));
    let mut asker = Asker::default();
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: edit,
            item: "Paste".into(),
        },
        &mut asker,
    );
    assert_eq!(result, Err(GestureStop::PasswordField(PasswordRefused)));
    assert_eq!(
        asker.outlined,
        ["Edit"],
        "the second reading follows the outline"
    );
    assert!(executor.log.is_empty(), "the menu never opened");
}

#[test]
fn a_stop_while_the_menu_opens_ends_the_gesture_without_a_question() {
    let window = file_window();
    let (menu, mut executor) = file_menu(&window, &["Save as", "Delete"]);
    let mut asker = Asker {
        // Two checks around the opener's outline; the next comes once the menu is open.
        stop_after: Some(2),
        ..Asker::default()
    };
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "Delete".into(),
        },
        &mut asker,
    );
    assert_eq!(result, Err(GestureStop::Failed(GestureError::Stopped)));
    assert!(
        asker.asked.is_empty(),
        "a stop is not turned into a question"
    );
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );
}

#[test]
fn a_pause_cancels_a_drag_in_progress() {
    let window = file_window();
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    let mut asker = Asker {
        paused: true,
        approve: true,
        ..Asker::default()
    };
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Drag {
            from: find(&window, "Notes"),
            to: find(&window, "Archive"),
        },
        &mut asker,
    );
    assert_eq!(result, Err(GestureStop::Failed(GestureError::Stopped)));
    assert!(executor.log.is_empty(), "nothing was dropped");
}

#[test]
fn a_gesture_in_words_names_every_control_it_touches() {
    let window = file_window();
    let (file, notes, archive) = (
        find(&window, "File"),
        find(&window, "Notes"),
        find(&window, "Archive"),
    );
    let words = |gesture: Gesture| {
        let words = gesture.words(&window);
        (words.action, words.controls, words.sentence)
    };
    assert_eq!(
        words(Gesture::Drag {
            from: notes,
            to: archive
        }),
        (
            "drag",
            "Notes onto Archive".into(),
            "Drag \"Notes\" onto \"Archive\"".into()
        )
    );
    assert_eq!(
        words(Gesture::Choose {
            menu: MenuSource::Opener(file),
            item: "Save as".into()
        }),
        (
            "choose from menu",
            "File > Save as".into(),
            "Choose \"Save as\" from the \"File\" menu".into()
        )
    );
    assert_eq!(
        words(Gesture::Choose {
            menu: MenuSource::ContextOf(notes),
            item: "Delete".into()
        }),
        (
            "choose from context menu",
            "Notes > Delete".into(),
            "Choose \"Delete\" from the context menu of \"Notes\"".into()
        )
    );
    assert_eq!(
        words(Gesture::Click {
            target: notes,
            click: Click::Right
        })
        .2,
        "Right-click \"Notes\""
    );
}

#[test]
fn a_paste_receiver_is_checked_again_just_before_the_item_is_chosen() {
    let window = snapshot(&[("Edit", Role::Other)]);
    let edit = MenuSource::Opener(find(&window, "Edit"));
    let mut executor = FixtureGestures::new(window.clone(), vec![(edit, vec!["Paste".into()])]);
    executor.password_after_reads = Some((2, Field::Focused));
    let mut asker = Asker::default();
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu: edit,
            item: "Paste".into(),
        },
        &mut asker,
    );
    assert_eq!(result, Err(GestureStop::PasswordField(PasswordRefused)));
    assert_eq!(
        executor.password_reads,
        [Field::Focused, Field::Focused, Field::Receiver],
        "the last reading is of the receiver, not the open menu's focus"
    );
    assert_eq!(
        asker.outlined,
        ["Edit", "Paste"],
        "it follows the item's outline"
    );
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(edit), FixtureStep::Closed],
        "nothing was pasted"
    );
}

#[test]
fn a_context_menu_paste_rechecks_its_control_just_before_the_item_is_chosen() {
    let window = snapshot(&[("User name", Role::Edit)]);
    let user = find(&window, "User name");
    let menu = MenuSource::ContextOf(user);
    let mut executor = FixtureGestures::new(window.clone(), vec![(menu, vec!["Paste".into()])]);
    executor.password_after_reads = Some((5, Field::Control(user)));
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "Paste".into(),
        },
        &mut Asker::default(),
    );
    assert_eq!(result, Err(GestureStop::PasswordField(PasswordRefused)));
    assert_eq!(executor.password_reads.len(), 6);
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );
}

#[test]
fn an_ordinary_fields_context_menu_paste_goes_through_after_the_menu_renews_the_window() {
    let window = snapshot(&[("Notes", Role::Edit)]);
    let notes = find(&window, "Notes");
    let menu = MenuSource::ContextOf(notes);
    let mut executor = FixtureGestures::new(window.clone(), vec![(menu, vec!["Paste".into()])]);
    let result = run_as(
        &mut executor,
        &window,
        &Gesture::Choose {
            menu,
            item: "Paste".into(),
        },
        &mut Asker::default(),
    );
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        executor.password_reads.last(),
        Some(&Field::MenuControl),
        "the menu's control is read as itself, not by its stale reference"
    );
    assert_eq!(
        executor.log.last(),
        Some(&FixtureStep::Chose("Paste".into()))
    );
}

#[test]
fn a_reference_from_before_the_menu_opened_does_not_read_while_it_is_open() {
    let window = snapshot(&[("Notes", Role::Edit)]);
    let notes = find(&window, "Notes");
    let menu = MenuSource::ContextOf(notes);
    let mut executor = FixtureGestures::new(window, vec![(menu, vec!["Paste".into()])]);
    assert_eq!(executor.is_password(Field::Control(notes)), Some(false));
    executor.open_menu(menu, &|| false).unwrap();
    assert_eq!(executor.is_password(Field::Control(notes)), None);
    assert_eq!(executor.is_password(Field::MenuControl), Some(false));
}

#[test]
fn a_left_or_double_click_on_paste_is_refused_while_the_focus_is_or_may_be_a_password_field() {
    let window = snapshot(&[("Paste", Role::Button), ("Copy", Role::Button)]);
    let paste = find(&window, "Paste");
    for click in [Click::Left, Click::Double] {
        for field in [
            "password",
            "unreadable",
            "becomes a password after the outline",
        ] {
            let mut executor = FixtureGestures::new(window.clone(), Vec::new());
            match field {
                "password" => executor.password_fields = vec![Field::Focused],
                "unreadable" => executor.unreadable_fields = vec![Field::Focused],
                _ => executor.password_after_reads = Some((1, Field::Focused)),
            }
            let run = run_with(
                &mut executor,
                &window,
                &Gesture::Click {
                    target: paste,
                    click,
                },
                true,
            );
            assert_eq!(
                run.result,
                Err(GestureStop::PasswordField(PasswordRefused)),
                "{click:?}, {field}"
            );
            assert!(
                executor.log.is_empty(),
                "{click:?}, {field}: nothing clicked"
            );
        }

        // A plain focused field takes the paste, and a button that puts no text in is
        // never checked.
        let mut executor = FixtureGestures::new(window.clone(), Vec::new());
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Click {
                target: paste,
                click,
            },
            true,
        );
        assert!(run.result.is_ok(), "{click:?}");
        assert_eq!(executor.password_reads, [Field::Focused, Field::Focused]);
        let mut executor = FixtureGestures::new(window.clone(), Vec::new());
        executor.password_fields = vec![Field::Focused];
        let run = run_with(
            &mut executor,
            &window,
            &Gesture::Click {
                target: find(&window, "Copy"),
                click,
            },
            true,
        );
        assert!(run.result.is_ok(), "{click:?}");
        assert!(executor.password_reads.is_empty());
    }
}

#[test]
fn a_dragged_item_left_its_place_only_when_it_is_gone_or_moved_onto_the_target() {
    let (source, outside) = (2, 9);
    let before = [1, 2, 3, 4];
    assert!(
        left_its_place(&before, &[1, 3, 4], &source, &outside),
        "moved out"
    );
    assert!(
        left_its_place(&before, &[2, 1, 3, 4], &source, &1),
        "moved first, onto 1"
    );
    assert!(
        left_its_place(&before, &[1, 3, 2, 4], &source, &3),
        "moved down, onto 3"
    );

    assert!(
        !left_its_place(&before, &before, &source, &3),
        "nothing moved"
    );
    assert!(
        !left_its_place(&before, &[9, 1, 2, 3, 4], &source, &3),
        "an unrelated item appeared before it"
    );
    assert!(
        !left_its_place(&before, &[2, 3, 4], &source, &3),
        "the item before it went away"
    );
    assert!(
        !left_its_place(&before, &[1, 2, 4, 3], &source, &outside),
        "two other items swapped"
    );
    assert!(
        !left_its_place(&[1, 3], &[1, 3], &source, &3),
        "an item never listed cannot be shown to move"
    );
}

#[test]
fn a_dragged_item_that_kept_its_place_while_others_swapped_across_it_did_not_move() {
    let (source, outside) = (2, 9);
    assert!(
        !left_its_place(&[1, 2, 4, 3], &[4, 2, 1, 3], &source, &outside),
        "two other items swapped across it"
    );
    let before = [3, 1, 2, 5, 4];
    for now in [
        [1, 5, 2, 4, 3],
        [5, 4, 2, 3, 1],
        [4, 3, 2, 1, 5],
        [3, 1, 2, 5, 4],
    ] {
        assert!(
            !left_its_place(&before, &now, &source, &outside),
            "a live list re-sorted around it: {now:?}"
        );
    }
    assert!(
        !left_its_place(&before, &[1, 5, 4, 2, 3], &source, &4),
        "a move while the others re-sorted cannot be told from the re-sort"
    );
}

#[test]
fn a_drop_counts_only_when_every_other_item_kept_its_order() {
    let source = 2;
    assert!(
        !left_its_place(&[1, 2, 3, 4], &[1, 4, 2, 3], &source, &4),
        "only the target moved"
    );
    assert!(
        !left_its_place(&[1, 2, 3, 4, 5], &[1, 3, 2, 5, 4], &source, &3),
        "it crossed the target while two other items swapped"
    );

    assert!(
        left_its_place(&[1, 2, 3, 4], &[1, 3, 4, 2], &source, &4),
        "a real drop onto 4"
    );
    assert!(
        left_its_place(&[1, 2, 3, 4], &[9, 1, 3, 4, 2], &source, &4),
        "a real drop onto 4 while an unrelated item appeared"
    );
    assert!(
        left_its_place(&[1, 2, 3, 4], &[1, 3, 2, 4], &source, &3),
        "a real drop that looks exactly like the target moving stays accepted"
    );
}

#[test]
fn another_item_crossing_a_dragged_item_that_stayed_put_is_no_drop() {
    let (source, outside) = (2, 9);
    for (before, now) in [([1, 2, 3, 4], [2, 1, 3, 4]), ([1, 2, 3, 4], [1, 4, 2, 3])] {
        assert!(
            !left_its_place(&before, &now, &source, &outside),
            "{before:?} -> {now:?} onto a target outside the list"
        );
    }
    assert!(
        !left_its_place(&[3, 1, 2, 5, 4], &[5, 4, 3, 2, 1], &source, &outside),
        "a re-sort that crossed it, onto a target outside the list"
    );
    assert!(
        !left_its_place(&[1, 2, 3, 4], &[1, 2, 4, 3], &source, &4),
        "the target came next to it; the dragged item did not move"
    );

    assert!(
        left_its_place(&[1, 2, 3, 4], &[1, 3, 4, 2], &source, &4),
        "a real reorder onto 4"
    );
    assert!(
        left_its_place(&[1, 2, 3, 4, 5], &[1, 3, 4, 2, 5], &source, &4),
        "a real reorder to just before 4"
    );
}

#[test]
fn a_slide_sets_the_value_without_a_move_question_and_fails_when_it_does_not_read_back() {
    let window = snapshot(&[("Volume", Role::Other), ("Delete level", Role::Other)]);
    let volume = find(&window, "Volume");
    let slide = |target, to: &str| Gesture::Slide {
        target,
        to: to.into(),
        onto: None,
    };
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());

    let run = run_with(&mut executor, &window, &slide(volume, "40"), false);
    assert_eq!(run.result.unwrap().verification(), Verification::Verified);
    assert!(run.asked.is_empty());
    assert_eq!(executor.log, [FixtureStep::Slid(volume, "40".into())]);

    let run = run_with(
        &mut executor,
        &window,
        &slide(find(&window, "Delete level"), "1"),
        false,
    );
    assert_eq!(run.result, Err(GestureStop::Declined(Impact::Delete)));

    executor.effective = false;
    let run = run_with(&mut executor, &window, &slide(volume, "60"), false);
    assert_eq!(
        run.result,
        Err(GestureStop::Failed(GestureError::NothingMoved))
    );
}

#[test]
fn a_number_that_names_a_control_is_a_drop_only_when_the_source_is_no_slider() {
    let window = snapshot(&[
        ("Volume", Role::Other),
        ("Report.txt", Role::Other),
        ("40", Role::Other),
    ]);
    let (volume, report, forty) = (
        find(&window, "Volume"),
        find(&window, "Report.txt"),
        find(&window, "40"),
    );
    let mut executor = FixtureGestures::new(window.clone(), Vec::new());
    executor.without_range = vec![report];
    let slide = |target| Gesture::Slide {
        target,
        to: "40".into(),
        onto: Some(forty),
    };

    let run = run_with(&mut executor, &window, &slide(volume), false);
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert!(run.asked.is_empty());
    assert_eq!(executor.log, [FixtureStep::Slid(volume, "40".into())]);

    let run = run_with(&mut executor, &window, &slide(report), true);
    assert!(run.result.is_ok(), "{:?}", run.result);
    assert_eq!(run.asked, [(Impact::Move, "move 'Report.txt'".into())]);
    assert_eq!(
        executor.log.last(),
        Some(&FixtureStep::Dragged(report, forty))
    );
}

/// A gesture whose input the system took in part may have acted, whatever ended it; one
/// that ended before any input went out keeps its reason.
#[test]
fn a_gesture_that_ended_after_its_input_went_out_is_interrupted() {
    let unplayed = |error, sent| GestureError::from(Unplayed { error, sent });
    for error in [
        PlayError::TimedOut,
        PlayError::Rejected,
        PlayError::StillHeld,
    ] {
        assert_eq!(
            unplayed(error, true),
            GestureError::Interrupted,
            "{error:?}"
        );
    }
    assert_eq!(unplayed(PlayError::TimedOut, false), GestureError::TimedOut);
    assert_eq!(
        unplayed(PlayError::Rejected, false),
        GestureError::Unavailable
    );
    assert_eq!(
        unplayed(PlayError::StillHeld, false),
        GestureError::InputStuck
    );
    assert_eq!(unplayed(PlayError::Stopped, true), GestureError::Stopped);
}
