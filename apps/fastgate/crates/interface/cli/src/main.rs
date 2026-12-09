//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod frame;
mod languages;
mod runview;
mod selection;
mod version;

fn main() -> std::process::ExitCode {
    languages::register_lint();
    #[cfg(not(target_os = "linux"))]
    {
        if let Err(error) = fastgate_exec::supervisor::enter() {
            eprintln!("fastgate: the worker could not enter its allocation: {error}");
            return std::process::ExitCode::from(3);
        }
        if let Some(exit) = fastgate_exec::supervisor::dispatch() {
            return exit;
        }
    }
    fastgate_exec::process::native_case::dispatch().unwrap_or_else(frame::main)
}
