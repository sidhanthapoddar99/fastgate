//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod runview;
mod selection;
mod version;

fn main() -> std::process::ExitCode {
    fastgate_process::sandbox::launch::dispatch()
        .or_else(fastgate_run::cargo_test::dispatch)
        .unwrap_or_else(frame::main)
}
