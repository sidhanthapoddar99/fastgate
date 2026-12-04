//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod runview;
mod selection;
mod version;

fn main() -> std::process::ExitCode {
    fastgate_exec::process::native_case::dispatch().unwrap_or_else(frame::main)
}
