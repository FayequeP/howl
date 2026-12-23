use std::{
    process::{self, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    actions::FixtureExecutor, commands::Grammar, core::contract::Engine, safety::FixedPolicy,
    uia::FixtureUi, verification::EventVerifier,
};

use super::{
    contract::{BenchTask, MemorySample, StepTiming, TaskResult, TaskStatus},
    tasks::windows_tasks,
};

pub fn run_howl_suite(iterations: usize) -> Vec<TaskResult> {
    windows_tasks()
        .iter()
        .map(|task| run_howl_task(task, iterations))
        .collect()
}

pub fn run_howl_task(task: &BenchTask, iterations: usize) -> TaskResult {
    let mut result = task_result(task, "howl", TaskStatus::Completed);
    if task.steps.is_empty() || iterations == 0 {
        result.status = TaskStatus::Failed("At least one step and iteration are required".into());
        return result;
    }

    result.memory_before = measure_process_memory();
    let start = Instant::now();
    'run: for iteration in 1..=iterations {
        result.iterations = iteration;
        for (index, step) in task.steps.iter().enumerate() {
            let mut reader = FixtureUi::new(step.snapshot.clone(), []);
            let mut events = FixtureUi::default();
            let mut actions = FixtureExecutor::new(step.snapshot.clone(), events.event_sink());
            let mut engine = Engine {
                reader: &mut reader,
                events: &mut events,
                commands: &Grammar,
                safety: &FixedPolicy,
                actions: &mut actions,
                verifier: &mut EventVerifier,
            };
            let step_start = Instant::now();
            let outcome = engine.run_step(step.command, Duration::from_millis(200));
            let duration_us = step_start.elapsed().as_micros();
            result.step_timings.push(StepTiming {
                iteration,
                step_index: index + 1,
                command: step.command,
                outcome,
                duration_us,
            });
            if outcome != step.expected {
                result.status = TaskStatus::Failed(format!(
                    "Iteration {iteration}, step {}: expected {:?}, got {outcome:?}",
                    index + 1,
                    step.expected,
                ));
                break 'run;
            }
        }
    }
    result.total_duration_us = Some(start.elapsed().as_micros());
    result.memory = measure_process_memory();

    let mut durations: Vec<_> = result
        .step_timings
        .iter()
        .map(|step| step.duration_us)
        .collect();
    durations.sort_unstable();
    result.p50_step_us = nearest_rank(&durations, 50);
    result.p95_step_us = nearest_rank(&durations, 95);
    result.max_step_us = durations.last().copied();
    result
}

pub(super) fn nearest_rank(sorted: &[u128], percentile: usize) -> Option<u128> {
    let rank = (sorted.len() as u128 * percentile as u128).div_ceil(100);
    sorted.get((rank as usize).checked_sub(1)?).copied()
}

pub fn run_freefall_comparison(tasks: &[BenchTask], freefall_cmd: Option<&str>) -> Vec<TaskResult> {
    tasks
        .iter()
        .map(|task| match freefall_cmd {
            Some(executable) => run_freefall_task(task, executable),
            None => task_result(
                task,
                "freefall",
                TaskStatus::Unavailable(
                    "No offline adapter configured; upstream Freefall requires macOS".into(),
                ),
            ),
        })
        .collect()
}

fn run_freefall_task(task: &BenchTask, executable: &str) -> TaskResult {
    let mut result = task_result(task, "freefall", TaskStatus::Completed);
    let start = Instant::now();
    let mut child = match Command::new(executable)
        .args(["--task", task.id, "--description", task.description])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            result.status = TaskStatus::Failed(format!("failed to launch adapter: {err}"));
            return result;
        }
    };
    let pid = child.id();
    let monitor = thread::spawn(move || process_memory(pid));
    let status = child.wait();
    let elapsed = start.elapsed().as_micros();
    result.status = match status {
        Ok(status) if status.success() => TaskStatus::Completed,
        Ok(status) if status.code() == Some(2) => {
            TaskStatus::Unavailable("Adapter does not support this task".into())
        }
        Ok(status) => TaskStatus::Failed(format!("Adapter exited with {status}")),
        Err(err) => TaskStatus::Failed(format!("Could not wait for adapter: {err}")),
    };
    let memory = monitor.join().ok().flatten();
    if !matches!(result.status, TaskStatus::Unavailable(_)) {
        result.total_duration_us = Some(elapsed);
        result.iterations = 1;
        result.memory = memory;
    }
    result
}

fn task_result(task: &BenchTask, runner: &'static str, status: TaskStatus) -> TaskResult {
    TaskResult {
        task_id: task.id,
        task_name: task.name,
        app: task.app,
        runner,
        status,
        iterations: 0,
        total_duration_us: None,
        step_timings: Vec::new(),
        p50_step_us: None,
        p95_step_us: None,
        max_step_us: None,
        memory_before: None,
        memory: None,
    }
}

pub fn measure_process_memory() -> Option<MemorySample> {
    process_memory(process::id())
}

#[cfg(windows)]
pub fn process_memory(pid: u32) -> Option<MemorySample> {
    let script = format!(
        "$p = Get-Process -Id {pid} -ErrorAction Stop; $p.WorkingSet64; $p.PeakWorkingSet64"
    );
    let output = Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    let mut values = stdout.split_whitespace();
    Some(MemorySample {
        working_set_bytes: values.next()?.parse().ok()?,
        peak_working_set_bytes: values.next()?.parse().ok()?,
    })
}

#[cfg(target_os = "linux")]
pub fn process_memory(pid: u32) -> Option<MemorySample> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let bytes = |key| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    Some(MemorySample {
        working_set_bytes: bytes("VmRSS:")?,
        peak_working_set_bytes: bytes("VmHWM:")?,
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_memory(_pid: u32) -> Option<MemorySample> {
    None
}

#[cfg(test)]
mod tests {
    use super::nearest_rank;

    #[test]
    fn nearest_rank_handles_empty_and_small_samples_and_rounds_up() {
        let sample: Vec<_> = (1..=21).collect();
        assert_eq!(nearest_rank(&sample, 50), Some(11));
        assert_eq!(nearest_rank(&sample, 95), Some(20));
        assert_eq!(nearest_rank(&[8], 95), Some(8));
        assert_eq!(nearest_rank(&[], 95), None);
    }
}
