//! The `fast-gate` binary: its commands, help, JSON output and exit codes.

use clap::Command;

fn command() -> Command {
    Command::new("fast-gate")
        .version(env!("CARGO_PKG_VERSION"))
        .about("fast-gate has no commands yet; they arrive in later stages.")
        .help_template("{about}\n")
}

fn main() {
    command().get_matches();
}
