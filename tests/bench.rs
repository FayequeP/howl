use std::process::Command;

use zipline::{
    bench::{
        contract::{BenchReport, TaskStatus},
        runner::{run_freefall_comparison, run_zipline_suite, run_zipline_task},
        tasks::windows_tasks,
    },
    core::contract::StepOutcome,
    verification::contract::Verification,
};

#[test]
fn all_five_fixture_tasks_verify_and_record_step_percentiles() {
    let results = run_zipline_suite(2);
    assert_eq!(results.len(), 5);
    for result in results {
        assert_eq!(result.status, TaskStatus::Completed, "{}", result.task_id);
        assert_eq!(result.iterations, 2);
        assert_eq!(result.step_timings.len(), 8);
        for (index, step) in result.step_timings.iter().enumerate() {
            assert_eq!(step.iteration, index / 4 + 1);
            assert_eq!(step.step_index, index % 4 + 1);
            assert_eq!(step.outcome, StepOutcome::Completed(Verification::Verified));
        }
        let mut sorted: Vec<_> = result
            .step_timings
            .iter()
            .map(|step| step.duration_us)
            .collect();
        sorted.sort_unstable();
        assert!(result.total_duration_us.unwrap() >= sorted.iter().sum());
        assert_eq!(result.p50_step_us, Some(sorted[3]));
        assert_eq!(result.p95_step_us, Some(sorted[7]));
        assert_eq!(result.max_step_us, Some(sorted[7]));
    }
}

#[test]
fn empty_and_unmatched_tasks_are_not_successes() {
    let mut task = windows_tasks().remove(0);
    let empty = run_zipline_task(&task, 0);
    assert!(matches!(empty.status, TaskStatus::Failed(_)));
    assert_eq!(empty.total_duration_us, None);
    assert!(empty.step_timings.is_empty());

    task.steps[0].command = "click non-existent button";
    let failed = run_zipline_task(&task, 2);
    assert!(matches!(failed.status, TaskStatus::Failed(_)));
    assert_eq!(failed.iterations, 1);
    assert_eq!(failed.step_timings.len(), 1);
    assert_eq!(failed.step_timings[0].outcome, StepOutcome::Unmatched);
}

#[test]
fn freefall_without_an_adapter_reports_no_measurements() {
    let tasks = windows_tasks();
    let results = run_freefall_comparison(&tasks, None);
    assert_eq!(results.len(), tasks.len());
    for (result, task) in results.iter().zip(tasks) {
        assert_eq!(result.task_id, task.id);
        assert!(
            matches!(&result.status, TaskStatus::Unavailable(reason) if reason.contains("macOS"))
        );
        assert_eq!(result.total_duration_us, None);
        assert_eq!(result.memory, None);
        assert!(result.step_timings.is_empty());
    }
    assert!(run_freefall_comparison(&[], None).is_empty());
}

#[test]
fn freefall_distinguishes_a_launch_failure_from_a_failed_task() {
    let mut tasks = windows_tasks();
    tasks.truncate(1);
    let missing = run_freefall_comparison(&tasks, Some("zipline-bench-nonexistent-executable"));
    assert!(
        matches!(&missing[0].status, TaskStatus::Failed(reason) if reason.starts_with("failed to launch adapter:"))
    );
    assert_eq!(missing[0].total_duration_us, None);
    let failed = run_freefall_comparison(&tasks, Some(env!("CARGO_BIN_EXE_zipline-bench")));
    assert!(matches!(failed[0].status, TaskStatus::Failed(_)));
    assert!(failed[0].total_duration_us.is_some());
}

#[test]
fn report_formats_empty_results_escapes_strings_and_keeps_absent_metrics_distinct() {
    let mut report = BenchReport {
        host_info: "Host | \"A\"\\\n\u{0001}".into(),
        results: Vec::new(),
    };
    assert_eq!(
        report.to_json(),
        r#"{
"host_info": "Host | \"A\"\\\n\u0001",
"results": [

]
}
"#,
    );
    assert!(report.to_markdown().contains(r"Host: Host \|"));
    report.results = run_freefall_comparison(&windows_tasks()[..1], None);
    assert!(
        report
            .to_markdown()
            .contains("| Notepad: Save a note | freefall | unavailable:")
    );
    let json = report.to_json();
    assert!(json.contains(r#""status":"unavailable""#));
    assert!(json.contains(r#""total_duration_us":null,"step_timings":[]"#));
}

#[test]
fn cli_rejects_invalid_flags_without_running_the_suite() {
    for args in [
        ["--iterations", "0"].as_slice(),
        ["--format", "xml"].as_slice(),
        ["--output"].as_slice(),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_zipline-bench"))
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8(output.stderr).unwrap().contains("Usage:"));
    }
}

#[test]
fn cli_fails_if_the_requested_freefall_adapter_cannot_launch() {
    let output = Command::new(env!("CARGO_BIN_EXE_zipline-bench"))
        .args([
            "--iterations",
            "1",
            "--freefall-cmd",
            "zipline-bench-nonexistent-executable",
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        report
            .matches("| freefall | failed: failed to launch adapter:")
            .count(),
        5
    );
}
