use crate::{core::contract::StepOutcome, uia::contract::Snapshot};

pub struct BenchStep {
    pub command: &'static str,
    pub snapshot: Snapshot,
    pub expected: StepOutcome,
}

pub struct BenchTask {
    pub id: &'static str,
    pub name: &'static str,
    pub app: &'static str,
    pub description: &'static str,
    pub steps: Vec<BenchStep>,
}

#[derive(Debug)]
pub struct StepTiming {
    pub iteration: usize,
    pub step_index: usize,
    pub command: &'static str,
    pub outcome: StepOutcome,
    pub duration_us: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemorySample {
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Completed,
    Failed(String),
    Unavailable(String),
}

#[derive(Debug)]
pub struct TaskResult {
    pub task_id: &'static str,
    pub task_name: &'static str,
    pub app: &'static str,
    pub runner: &'static str,
    pub status: TaskStatus,
    pub iterations: usize,
    pub total_duration_us: Option<u128>,
    pub step_timings: Vec<StepTiming>,
    pub p50_step_us: Option<u128>,
    pub p95_step_us: Option<u128>,
    pub max_step_us: Option<u128>,
    pub memory_before: Option<MemorySample>,
    pub memory: Option<MemorySample>,
}

pub struct BenchReport {
    pub host_info: String,
    pub results: Vec<TaskResult>,
}
