//! The `fast-gate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod selection;

fn main() -> std::process::ExitCode {
    frame::main()
}
