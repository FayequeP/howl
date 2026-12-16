#![forbid(unsafe_code)]

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    howlpc::app::run_cli(env::args().skip(1))
}
