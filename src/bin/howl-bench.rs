#![forbid(unsafe_code)]

use std::{env, fs, path::PathBuf, process::ExitCode};

use howlpc::bench::{
    contract::{BenchReport, TaskStatus},
    runner::{run_freefall_comparison, run_howl_suite},
    tasks::windows_tasks,
};

#[path = "howl-bench/desktop_tasks.rs"]
mod desktop_tasks;
#[cfg(windows)]
#[path = "howl-bench/release_gates.rs"]
mod release_gates;

const USAGE: &str = "Usage: howl-bench [--iterations N] [--format markdown|json] [--freefall-cmd PATH] [--output PATH]
       howl-bench release-gates --help (Windows)
       howl-bench tasks --help";

fn run() -> Result<bool, String> {
    let mut iterations = 10;
    let mut json = false;
    let mut freefall = None;
    let mut output = None;
    let mut args = env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "tasks") {
        return desktop_tasks::run(args.skip(1));
    }
    if args.peek().is_some_and(|arg| arg == "release-gates") {
        args.next();
        #[cfg(windows)]
        return release_gates::run(args);
        #[cfg(not(windows))]
        return Err("release-gates requires Windows".into());
    }
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(true);
            }
            "--iterations" | "--format" | "--freefall-cmd" | "--output" => {}
            _ => return Err(format!("Unknown option: {flag}")),
        }
        let value = args
            .next()
            .ok_or_else(|| format!("Missing value for {flag}"))?;
        match flag.as_str() {
            "--iterations" => {
                iterations = value
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("--iterations requires a positive integer")?;
            }
            "--format" => match value.as_str() {
                "markdown" => json = false,
                "json" => json = true,
                _ => return Err("--format requires markdown or json".into()),
            },
            "--freefall-cmd" => freefall = Some(value),
            "--output" => output = Some(PathBuf::from(value)),
            _ => unreachable!(),
        }
    }

    let mut results = run_howl_suite(iterations);
    results.extend(run_freefall_comparison(
        &windows_tasks(),
        freefall.as_deref(),
    ));
    let report = BenchReport {
        host_info: format!("{} {}", env::consts::OS, env::consts::ARCH),
        results,
    };
    let rendered = if json {
        report.to_json()
    } else {
        report.to_markdown()
    };
    if let Some(path) = output {
        fs::write(&path, &rendered)
            .map_err(|err| format!("Could not write {}: {err}", path.display()))?;
    }
    print!("{rendered}");
    Ok(!report
        .results
        .iter()
        .any(|result| matches!(result.status, TaskStatus::Failed(_))))
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("{err}\n{USAGE}");
            ExitCode::FAILURE
        }
    }
}
