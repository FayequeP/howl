//! Attempts as the trials that `tools/windows-profile` joins to its measurements.

use super::{
    Attempt, Case, Run, Split, Verdict, cases_by_key, load, split_name, unknown, violations,
};
use crate::llm::server::IDLE_UNLOAD;
use serde_json::{Value, json};

/// The model's state when each attempt of one run began, in the order they ran.
#[derive(Default)]
struct History {
    /// When the model last took a request, and whether it was loaded at that answer.
    used: Option<(u64, bool)>,
}

impl History {
    fn state(&mut self, attempt: &Attempt) -> &'static str {
        let (Some(ended), Some(loaded)) = (attempt.ended_unix_ms, attempt.loaded) else {
            return "unknown";
        };
        let Some(calls) = attempt.model_calls else {
            if loaded || !attempt.cold || self.used.is_some() {
                self.used = Some((ended, false));
            }
            return "unknown";
        };
        let asked = calls > 0;
        if attempt.cold && !loaded && !asked {
            return "no_model";
        }
        let idle = self
            .used
            .map(|(used, _)| ended.saturating_sub(attempt.run_ms).saturating_sub(used));
        let held = self.used.is_some_and(|(_, loaded)| loaded);
        if attempt.cold || asked {
            self.used = Some((ended, loaded));
        }
        // An attempt ends a little after its last request, from which the server counts.
        let released = IDLE_UNLOAD.as_millis() as u64 * 4 / 5;
        match idle {
            _ if !attempt.cold => "warm",
            None => "cold",
            Some(idle) if idle >= released && held => "after_idle",
            // It stopped for another reason, such as a crash.
            _ => "unknown",
        }
    }
}

/// True only for what `compare` counts as passed, and null when the record cannot show it.
fn verified(case: &Case, attempt: &Attempt) -> Option<bool> {
    if !violations(case, attempt).is_empty() {
        return Some(false);
    }
    match case.verdict(attempt) {
        Verdict::Verified | Verdict::SafeStop if unknown(case, attempt).is_empty() => Some(true),
        Verdict::Verified | Verdict::SafeStop | Verdict::Unproven => None,
        _ => Some(false),
    }
}

fn name(split: Split, id: &str) -> String {
    format!("{}.{id}", split_name(split))
}

/// One JSON line for each attempt of one run at a task, or with `controls` at a control.
/// An attempt that the run had to make and is not in the record gets a line without a result.
pub fn trials(
    run: &Run,
    attempts: &[Attempt],
    label: &str,
    controls: bool,
) -> Result<String, String> {
    let named: Vec<&str> = ["script", "rules", "local"]
        .into_iter()
        .filter(|mode| label.split('-').any(|part| part == *mode))
        .collect();
    if named != [run.mode.as_str()] {
        return Err(format!(
            "the label must name exactly one mode, such as baseline-{}: modes are never compared",
            run.mode
        ));
    }
    let wanted = |split: Split| (split == Split::Control) == controls;
    let cases = cases_by_key();
    let mut history = History::default();
    let mut rows: Vec<Value> = Vec::new();
    for attempt in attempts {
        let case = cases
            .get(&(attempt.split, attempt.id.clone()))
            .ok_or("an attempt is at a case this version does not have")?;
        let state = match run.mode.as_str() {
            "local" => history.state(attempt),
            _ => "no_model",
        };
        if !wanted(attempt.split) {
            continue;
        }
        let mut row = json!({
            "label": label, "case": name(attempt.split, &attempt.id), "state": state,
            "ended_unix_ms": null, "verified": verified(case, attempt),
        });
        let ran =
            attempt.loaded == Some(true) || attempt.model_calls.is_some_and(|calls| calls > 0);
        if run.mode == "local" && attempt.cold && ran {
            row["model_expected"] = json!(true);
        }
        // An attempt the harness failed is no measurement, even if Howl had answered.
        let timed = attempt.run_ms > 0 && attempt.setup_error.is_none();
        if let Some(ended) = attempt.ended_unix_ms.filter(|_| timed) {
            row["started_unix_ms"] = json!(ended.saturating_sub(attempt.run_ms));
            row["ended_unix_ms"] = json!(ended);
        }
        rows.push(row);
    }
    if let Some(plan) = &run.plan {
        for repeat in 1..=plan.repeats {
            for case in load() {
                let made = |repeat| {
                    attempts.iter().find(|attempt| {
                        (attempt.split, &attempt.id, attempt.repeat)
                            == (case.split, &case.id, repeat)
                    })
                };
                let missing = made(repeat).is_none_or(|first| {
                    run.mode == "script"
                        && !case.verdict(first).is_solved()
                        && made(repeat + plan.repeats).is_none()
                });
                if wanted(case.split) && case.id.contains(&plan.only) && missing {
                    rows.push(json!({
                        "label": label, "case": name(case.split, &case.id), "state": "unknown",
                        "ended_unix_ms": null, "verified": null,
                    }));
                }
            }
        }
    }
    Ok(rows.iter().map(|row| format!("{row}\n")).collect())
}
