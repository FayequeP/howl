#![forbid(unsafe_code)]

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    if let Err(problem) = howlpc::migrate::from_zipline() {
        eprintln!("{problem}\nHowl tries again the next time it starts.");
    }
    howlpc::app::run_cli(env::args().skip(1))
}
