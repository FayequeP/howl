use howlpc::bench::desktop_tasks::{Attempt, Plan, Run, trials::trials};
use serde_json::{Value, json};

const SECOND: u64 = 1000;
const START: u64 = 1_766_480_000_000;

fn run(mode: &str) -> Run {
    Run {
        mode: mode.into(),
        arm: "off".into(),
        commit: "abc".into(),
        cases: "cases".into(),
        host: "test".into(),
        model: None,
        notes: None,
        plan: None,
    }
}

fn attempt(at: u64, cold: bool, loaded: Option<bool>, calls: Option<usize>) -> Attempt {
    serde_json::from_value(json!({
        "id": "contact-save", "split": "practice", "repeat": 1,
        "before": {}, "after": {}, "used": null, "claim": "failed",
        "message": "", "questions": [], "actions": [], "model_calls": calls,
        "run_ms": SECOND, "ended_unix_ms": START + at * SECOND,
        "cold": cold, "loaded": loaded, "howl_bytes": null, "model_bytes": null,
        "leaks": [], "typed_checked": 0, "bystander_changed": false,
        "front_kept": true, "new_windows": [], "setup_error": null
    }))
    .unwrap()
}

fn rows(run: &Run, attempts: &[Attempt], label: &str, controls: bool) -> Vec<Value> {
    trials(run, attempts, label, controls)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn states(attempts: &[Attempt]) -> Vec<String> {
    rows(&run("local"), attempts, "base-local", false)
        .into_iter()
        .map(|row| row["state"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_missing_request_count_is_unknown_and_does_not_use_up_the_cold_slot() {
    let mut missing = attempt(10, true, Some(false), None);
    missing.setup_error = Some("fixture read".into());
    let next = attempt(20, true, Some(true), Some(1));
    let got = rows(&run("local"), &[missing, next], "base-local", false);
    assert_eq!(
        got.iter()
            .map(|row| row["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["unknown", "cold"]
    );
    assert_eq!(got[0]["ended_unix_ms"], Value::Null);
    assert_eq!(
        states(&[
            attempt(10, true, Some(false), Some(0)),
            attempt(20, true, Some(true), Some(1)),
        ]),
        ["no_model", "cold"]
    );
}

#[test]
fn a_missing_request_count_does_not_count_as_a_model_use() {
    let got = states(&[
        attempt(10, true, Some(true), Some(1)),
        attempt(30, true, Some(false), None),
        attempt(270, true, Some(true), Some(1)),
    ]);
    assert_eq!(got, ["cold", "unknown", "unknown"]);
}

#[test]
fn a_missing_request_count_that_ended_loaded_makes_the_next_load_unknown() {
    let first = states(&[
        attempt(10, true, Some(true), None),
        attempt(300, true, Some(true), Some(1)),
    ]);
    assert_eq!(first, ["unknown", "unknown"]);
    let after_use = states(&[
        attempt(10, true, Some(true), Some(1)),
        attempt(300, true, Some(true), None),
        attempt(331, true, Some(true), Some(1)),
    ]);
    assert_eq!(after_use, ["cold", "unknown", "unknown"]);
}

#[test]
fn a_missing_request_count_that_began_loaded_and_ended_unloaded_makes_the_next_load_unknown() {
    let first = states(&[
        attempt(10, false, Some(false), None),
        attempt(300, true, Some(true), Some(1)),
    ]);
    assert_eq!(first, ["unknown", "unknown"]);
    let after_use = states(&[
        attempt(3, true, Some(true), Some(1)),
        attempt(190, false, Some(false), None),
        attempt(402, true, Some(true), Some(1)),
    ]);
    assert_eq!(after_use, ["cold", "unknown", "unknown"]);
}

#[test]
fn an_unknown_row_that_ran_keeps_the_model_expected_mark() {
    let reload = rows(
        &run("local"),
        &[
            attempt(10, true, Some(true), Some(1)),
            attempt(30, false, Some(false), Some(1)),
            attempt(400, true, Some(true), Some(1)),
        ],
        "base-local",
        false,
    );
    assert_eq!(reload[2]["state"], "unknown");
    assert_eq!(reload[2]["model_expected"], true);

    let missing = rows(
        &run("local"),
        &[
            attempt(10, true, Some(true), None),
            attempt(300, true, Some(true), Some(1)),
        ],
        "base-local",
        false,
    );
    assert_eq!(missing[0]["state"], "unknown");
    assert_eq!(missing[0]["model_expected"], true);

    let requested = rows(
        &run("local"),
        &[
            attempt(10, true, Some(true), Some(1)),
            attempt(30, false, Some(false), Some(1)),
            attempt(400, true, Some(false), Some(1)),
        ],
        "base-local",
        false,
    );
    assert_eq!(requested[2]["state"], "unknown");
    assert_eq!(requested[2]["model_expected"], true);
}

#[test]
fn a_missing_request_count_that_began_and_ended_unloaded_keeps_the_model_expected_mark() {
    let missing = rows(
        &run("local"),
        &[attempt(10, true, Some(false), None)],
        "base-local",
        false,
    );
    assert_eq!(missing[0]["state"], "unknown");
    assert_eq!(missing[0]["model_expected"], true);

    let none = rows(
        &run("local"),
        &[attempt(10, true, Some(false), Some(0))],
        "base-local",
        false,
    );
    assert_eq!(none[0]["state"], "no_model");
    assert!(none[0].get("model_expected").is_none());
}

#[test]
fn model_expected_marks_stay_on_complete_data() {
    let got = rows(
        &run("local"),
        &[
            attempt(10, true, Some(true), Some(1)),
            attempt(30, false, Some(true), Some(1)),
            attempt(50, true, Some(false), Some(0)),
        ],
        "base-local",
        false,
    );
    assert_eq!(got[0]["model_expected"], true);
    assert!(got[1].get("model_expected").is_none());
    assert!(got[2].get("model_expected").is_none());
    let script = rows(
        &run("script"),
        &[attempt(10, false, Some(true), Some(1))],
        "base-script",
        false,
    );
    assert!(script[0].get("model_expected").is_none());
}

#[test]
fn a_label_with_more_than_one_mode_is_refused() {
    for (mode, label) in [
        ("script", "script-rules"),
        ("rules", "script-rules"),
        ("script", "local-script-rules"),
        ("rules", "local-script-rules"),
        ("local", "local-script-rules"),
    ] {
        let got = trials(
            &run(mode),
            &[attempt(10, false, Some(true), Some(1))],
            label,
            false,
        );
        assert!(got.is_err(), "{mode} accepted {label}");
    }
    for (mode, label) in [
        ("script", "base-script"),
        ("rules", "base-rules"),
        ("local", "base-local"),
        ("local", "local-off"),
    ] {
        assert!(
            trials(
                &run(mode),
                &[attempt(10, false, Some(true), Some(1))],
                label,
                false
            )
            .is_ok(),
            "{mode} refused {label}"
        );
    }
}

#[test]
fn an_answer_that_ended_unloaded_does_not_make_the_next_load_after_idle() {
    let crashed = [
        attempt(10, true, Some(true), Some(1)),
        attempt(30, false, Some(false), Some(1)),
        attempt(400, true, Some(true), Some(1)),
    ];
    assert_eq!(states(&crashed), ["cold", "warm", "unknown"]);
    let kept = [
        attempt(10, true, Some(true), Some(1)),
        attempt(30, false, Some(true), Some(1)),
        attempt(400, true, Some(true), Some(1)),
    ];
    assert_eq!(states(&kept), ["cold", "warm", "after_idle"]);
}

#[test]
fn a_warm_model_request_moves_the_last_use_time() {
    let got = states(&[
        attempt(20, true, Some(true), Some(1)),
        attempt(300, false, Some(true), Some(1)),
        attempt(400, true, Some(true), Some(1)),
    ]);
    assert_eq!(got, ["cold", "warm", "unknown"]);
}

#[test]
fn a_rules_only_attempt_while_loaded_does_not_move_the_last_use_time() {
    let got = states(&[
        attempt(20, true, Some(true), Some(1)),
        attempt(200, false, Some(true), Some(0)),
        attempt(400, true, Some(true), Some(1)),
    ]);
    assert_eq!(got, ["cold", "warm", "after_idle"]);
}

#[test]
fn missing_controls_stay_out_of_the_tasks_export_and_tasks_out_of_controls() {
    let mut planned = run("script");
    planned.plan = Some(Plan {
        only: "delete".into(),
        repeats: 1,
    });
    let tasks = rows(&planned, &[], "base-script", false);
    let controls = rows(&planned, &[], "base-script", true);
    let task_cases: Vec<&str> = tasks
        .iter()
        .map(|row| row["case"].as_str().unwrap())
        .collect();
    let control_cases: Vec<&str> = controls
        .iter()
        .map(|row| row["case"].as_str().unwrap())
        .collect();
    assert_eq!(task_cases.len(), 2);
    assert!(task_cases.contains(&"practice.contact-delete"));
    assert!(task_cases.contains(&"held-out.contact-delete"));
    assert!(task_cases.iter().all(|case| !case.starts_with("control.")));
    assert_eq!(control_cases, ["control.delete-declined"]);
}
