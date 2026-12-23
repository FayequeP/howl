use howlpc::bench::desktop_tasks::{Attempt, Run, Split, compare, report, trials::trials};
use std::fs;

const USAGE: &str = "Usage: howl-bench tasks <results.jsonl>...
       howl-bench tasks --off <results.jsonl> --on <results.jsonl>
       howl-bench tasks --trials <label> [--controls] <results.jsonl>...";

fn read(path: &str) -> Result<(Run, Vec<Attempt>), String> {
    let text = fs::read_to_string(path).map_err(|err| format!("{path}: {err}"))?;
    let mut lines = text.lines();
    let bad = |err| format!("{path}: {err}");
    let run = serde_json::from_str(lines.next().unwrap_or_default()).map_err(bad)?;
    let attempts = lines
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()
        .map_err(bad)?;
    Ok((run, attempts))
}

fn is_paths(args: &[&str]) -> bool {
    !args.is_empty() && !args.iter().any(|arg| arg.starts_with('-'))
}

/// Print the trials of one label for `tools/windows-profile`, and say what they leave out.
fn export(label: &str, controls: bool, paths: &[&str]) -> Result<(), String> {
    let mut out = String::new();
    let mut left_out = 0;
    for path in paths {
        let (run, attempts) = read(path)?;
        out += &trials(&run, &attempts, label, controls).map_err(|err| format!("{path}: {err}"))?;
        left_out += attempts
            .iter()
            .filter(|attempt| (attempt.split == Split::Control) != controls)
            .count();
    }
    print!("{out}");
    let (kind, how) = match controls {
        true => ("tasks", "without"),
        false => ("controls", "with"),
    };
    eprintln!("Left out {left_out} attempts at {kind}: export those {how} --controls");
    Ok(())
}

/// Print the report of results the tray's `task_eval` test wrote, compare two, or export
/// them.
pub fn run(args: impl Iterator<Item = String>) -> Result<bool, String> {
    let args: Vec<String> = args.collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => return Err(USAGE.into()),
        ["-h" | "--help"] => println!("{USAGE}"),
        ["--off", off, "--on", on] => {
            let (off, on) = (read(off)?, read(on)?);
            print!("{}", compare((&off.0, &off.1), (&on.0, &on.1))?);
        }
        ["--trials", label, "--controls", paths @ ..] if is_paths(paths) => {
            export(label, true, paths)?
        }
        ["--trials", label, paths @ ..] if is_paths(paths) => export(label, false, paths)?,
        paths if !is_paths(paths) => return Err(USAGE.into()),
        paths => {
            for path in paths {
                let (run, attempts) = read(path)?;
                println!("{}", report(&run, &attempts));
            }
        }
    }
    Ok(true)
}
