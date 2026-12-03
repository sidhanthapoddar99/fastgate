//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod runview;
mod selection;

// Each declared dependency that no command calls yet is held here, so Cargo's unused-dependency
// lint stays quiet. Remove a line once a command uses the crate.
use fastgate_answer as _;
use fastgate_passes as _;
use fastgate_reuse as _;
use fastgate_tree as _;
use fastgate_walk as _;

fn main() -> std::process::ExitCode {
    fastgate_process::sandbox::launch::dispatch()
        .or_else(fastgate_process::process::capture::dispatch_case)
        .or_else(fastgate_run::cargo_test::dispatch)
        .or_else(fastgate_run::nextest::dispatch)
        .or_else(fastgate_run::go_test::dispatch)
        .unwrap_or_else(frame::main)
}
