use std::fmt::Write;

use super::contract::{BenchReport, MemorySample, TaskResult, TaskStatus};

impl BenchReport {
    pub fn to_markdown(&self) -> String {
        let mut output = format!(
            "# Zipline benchmark\n\nHost: {}\n\n{}\n{}\n",
            markdown_cell(&self.host_info),
            "| Task | Runner | Status | Iterations | Steps | Total (µs) | p50 step (µs) | p95 step (µs) | Max step (µs) | Working set before (bytes) | Working set (bytes) | Peak working set (bytes) |",
            "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        );
        for result in &self.results {
            let (status, reason) = result.status.parts();
            let status =
                reason.map_or_else(|| status.into(), |reason| format!("{status}: {reason}"));
            let metric = |value: Option<u128>| value.map_or_else(|| "—".into(), |v| v.to_string());
            writeln!(
                output,
                "| {}: {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                markdown_cell(result.app),
                markdown_cell(result.task_name),
                result.runner,
                markdown_cell(&status),
                result.iterations,
                result.step_timings.len(),
                metric(result.total_duration_us),
                metric(result.p50_step_us),
                metric(result.p95_step_us),
                metric(result.max_step_us),
                metric(result.memory_before.map(|m| m.working_set_bytes.into())),
                metric(result.memory.map(|m| m.working_set_bytes.into())),
                metric(result.memory.map(|m| m.peak_working_set_bytes.into())),
            )
            .unwrap();
        }
        output
    }

    pub fn to_json(&self) -> String {
        let results = self
            .results
            .iter()
            .map(result_json)
            .collect::<Vec<_>>()
            .join(",\n");
        format!(
            "{{\n\"host_info\": {},\n\"results\": [\n{results}\n]\n}}\n",
            json_string(&self.host_info),
        )
    }
}

impl TaskStatus {
    fn parts(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::Completed => ("completed", None),
            Self::Failed(reason) => ("failed", Some(reason)),
            Self::Unavailable(reason) => ("unavailable", Some(reason)),
        }
    }
}

fn result_json(result: &TaskResult) -> String {
    let (status, reason) = result.status.parts();
    let steps = result
        .step_timings
        .iter()
        .map(|step| {
            format!(
                concat!(
                    "{{\"iteration\":{},\"step_index\":{},\"command\":{},",
                    "\"outcome\":{},\"duration_us\":{}}}",
                ),
                step.iteration,
                step.step_index,
                json_string(step.command),
                json_string(&format!("{:?}", step.outcome)),
                step.duration_us,
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        concat!(
            "{{\"task_id\":{},\"task_name\":{},\"app\":{},\"runner\":{},\"status\":{},\"reason\":{},",
            "\"iterations\":{},\"total_duration_us\":{},\"step_timings\":[{}],",
            "\"p50_step_us\":{},\"p95_step_us\":{},\"max_step_us\":{},",
            "\"memory_before\":{},\"memory\":{}}}",
        ),
        json_string(result.task_id),
        json_string(result.task_name),
        json_string(result.app),
        json_string(result.runner),
        json_string(status),
        reason.map_or_else(|| "null".into(), json_string),
        result.iterations,
        json_number(result.total_duration_us),
        steps,
        json_number(result.p50_step_us),
        json_number(result.p95_step_us),
        json_number(result.max_step_us),
        memory_json(result.memory_before),
        memory_json(result.memory),
    )
}

fn memory_json(memory: Option<MemorySample>) -> String {
    memory.map_or_else(
        || "null".into(),
        |sample| {
            format!(
                "{{\"working_set_bytes\":{},\"peak_working_set_bytes\":{}}}",
                sample.working_set_bytes, sample.peak_working_set_bytes,
            )
        },
    )
}

fn json_number(value: Option<u128>) -> String {
    value.map_or_else(|| "null".into(), |v| v.to_string())
}

fn json_string(value: &str) -> String {
    let mut escaped = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            '\0'..='\u{001f}' => write!(escaped, "\\u{:04x}", ch as u32).unwrap(),
            _ => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

fn markdown_cell(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\r', '\n'], " ")
}
