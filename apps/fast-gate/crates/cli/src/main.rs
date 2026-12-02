//! The `fast-gate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod runview;
mod selection;

fn main() -> std::process::ExitCode {
    fast_gate_process::sandbox::launch::dispatch()
        .or_else(fast_gate_run::cargo_test::dispatch)
        .or_else(fast_gate_run::nextest::dispatch)
        .or_else(fast_gate_run::go_test::dispatch)
        .unwrap_or_else(frame::main)
}
