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

fn run_with(
    executor: &mut FixtureGestures,
    snapshot: &Snapshot,
    gesture: &Gesture,
    approve: bool,
) -> Run {
    let mut asked = Vec::new();
    let mut confirm = |impact, what: &str| {
        asked.push((impact, what.to_owned()));
        approve
    };
    let result = run(
        executor,
        snapshot,
        gesture,
        Guard {
            gate: &FixedPolicy,
            require_confirmation: false,
            confirm: &mut confirm,
            stop: &|| false,
        },
    );
    Run { asked, result }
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
        false,
    );
    assert_eq!(run.result.unwrap().verification(), Verification::Verified);
    assert!(run.asked.is_empty());
    assert_eq!(executor.log, [FixtureStep::Dragged(report, archive)]);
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
    let checks = Cell::new(0);
    let stop = || {
        checks.set(checks.get() + 1);
        checks.get() > 1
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
            confirm: &mut |_, _| true,
            stop: &stop,
        },
    );
    assert_eq!(result, Err(GestureStop::Failed(GestureError::Stopped)));
    assert_eq!(
        executor.log,
        [FixtureStep::Opened(menu), FixtureStep::Closed]
    );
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
    let mut asked = Vec::new();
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
            confirm: &mut |impact, what: &str| {
                asked.push((impact, what.to_owned()));
                false
            },
            stop: &|| false,
        },
    );
    assert_eq!(result, Err(GestureStop::Declined(Impact::Unknown)));
    assert_eq!(asked, [(Impact::Unknown, "right-click 'Notes'".into())]);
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
