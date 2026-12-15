#![forbid(unsafe_code)]

use std::{env, process::ExitCode};

fn main() -> ExitCode {
    zipline::app::run_cli(env::args().skip(1))
}
