use howlpc::bench::desktop_tasks::{Attempt, Run, compare, report};
use std::fs;

const USAGE: &str = "Usage: howl-bench tasks <results.jsonl>...
       howl-bench tasks --off <results.jsonl> --on <results.jsonl>";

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

/// Print the report of results the tray's `task_eval` test wrote, or compare two.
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
        paths if paths.iter().any(|path| path.starts_with('-')) => return Err(USAGE.into()),
        paths => {
            for path in paths {
                let (run, attempts) = read(path)?;
                println!("{}", report(&run, &attempts));
            }
        }
    }
    Ok(true)
}
