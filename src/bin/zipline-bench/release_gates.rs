use std::{fs, path::Path};

use zipline::bench::release_gates::{Config, Limits, run as benchmark};

const USAGE: &str = "Usage: zipline-bench release-gates --vosk-dll PATH --vosk-model PATH --pcm PATH --last-spoken-sample N
       [--release-sample N] [--iterations N] [--warmups N] [--dispatch-p95-us N] [--verified-p95-us N]
       [--peak-working-set-bytes N] [--peak-private-bytes N] [--output PATH]";

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<bool, String> {
    run_inner(args).map_err(|err| format!("{err}\n{USAGE}"))
}

fn run_inner(mut args: impl Iterator<Item = String>) -> Result<bool, String> {
    let mut dll = None;
    let mut model = None;
    let mut pcm = None;
    let mut last_spoken_sample = None;
    let mut release_sample = None;
    let mut output = None;
    let mut warmup_runs = 5;
    let mut runs = 50;
    let mut limits = Limits::default();

    while let Some(flag) = args.next() {
        if matches!(flag.as_str(), "-h" | "--help") {
            println!("{USAGE}");
            return Ok(true);
        }
        let value = args
            .next()
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        match flag.as_str() {
            "--vosk-dll" => dll = Some(value),
            "--vosk-model" => model = Some(value),
            "--pcm" => pcm = Some(value),
            "--last-spoken-sample" => last_spoken_sample = Some(positive(&value, &flag)?),
            "--release-sample" => release_sample = Some(positive(&value, &flag)?),
            "--output" => output = Some(value),
            "--warmups" => warmup_runs = positive(&value, &flag)?,
            "--iterations" => runs = positive(&value, &flag)?,
            "--dispatch-p95-us" => limits.dispatch_p95_us = positive(&value, &flag)?,
            "--verified-p95-us" => limits.verified_p95_us = positive(&value, &flag)?,
            "--peak-working-set-bytes" => limits.peak_working_set_bytes = positive(&value, &flag)?,
            "--peak-private-bytes" => limits.peak_private_bytes = positive(&value, &flag)?,
            _ => return Err(format!("Unknown option: {flag}")),
        }
    }

    let required_path = |value: Option<String>, flag: &str| {
        value
            .map(std::path::PathBuf::from)
            .ok_or_else(|| format!("Missing {flag}"))
    };
    let report = benchmark(Config {
        dll: &required_path(dll, "--vosk-dll")?,
        model: &required_path(model, "--vosk-model")?,
        pcm: &required_path(pcm, "--pcm")?,
        last_spoken_sample: last_spoken_sample.ok_or("Missing --last-spoken-sample")?,
        release_sample,
        warmup_runs,
        runs,
        limits,
    })
    .map_err(|err| err.to_string())?;
    let rendered = serde_json::to_string_pretty(&report).map_err(|err| err.to_string())?;
    if let Some(path) = output {
        fs::write(Path::new(&path), &rendered)
            .map_err(|err| format!("Could not write {path}: {err}"))?;
    }
    println!("{rendered}");
    Ok(report.passed)
}

fn positive<T>(value: &str, flag: &str) -> Result<T, String>
where
    T: std::str::FromStr + PartialOrd + Default,
{
    value
        .parse()
        .ok()
        .filter(|n| *n > T::default())
        .ok_or_else(|| format!("{flag} requires a positive integer"))
}
