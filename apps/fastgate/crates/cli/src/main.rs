//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod runview;
mod selection;
mod version;

fn main() -> std::process::ExitCode {
    fastgate_process::sandbox::launch::dispatch()
        .or_else(fastgate_process::process::capture::dispatch_case)
        .or_else(fastgate_run::cargo_test::dispatch)
        .or_else(fastgate_run::nextest::dispatch)
        .or_else(fastgate_run::go_test::dispatch)
        .or_else(commands::pregate::dispatch)
        .unwrap_or_else(frame::main)
}
