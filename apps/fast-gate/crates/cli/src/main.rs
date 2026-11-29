//! The `fast-gate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod render;

use clap::Command;
use std::process::ExitCode;

fn command() -> Command {
    Command::new("fast-gate")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Selects, builds, tests, lints and caches for every major language.")
        .subcommand_required(true)
        .subcommand(commands::check::command())
        .subcommand(commands::config::command())
}

fn main() -> ExitCode {
    let matches = command().get_matches();
    let code = match matches.subcommand() {
        Some(("check", m)) => commands::check::run(m),
        Some(("config", m)) => commands::config::run(m),
        _ => 2,
    };
    ExitCode::from(code)
}
