//! The `fastgate` binary: its commands, help, JSON output and exit codes.

mod commands;
mod fault;
mod frame;
mod languages;
mod runview;
mod selection;
#[cfg(all(test, target_os = "linux"))]
mod testing;
mod version;
mod warnings;

fn main() -> std::process::ExitCode {
    if let Some(code) = fastgate_lang_rust::builds::incremental::save_on_exit() {
        return code;
    }
    if let Some(code) = fastgate_lang_rust::builds::incremental::stand_in_for_rustc() {
        return code;
    }
    if let Some(code) = fastgate_lang_rust::runner::stand_in_for_rustdoc() {
        return code;
    }
    if let Some(code) = fastgate_lang_rust::clippy::stand_in_for_cargo() {
        return code;
    }
    if let Some(code) = fastgate_lang_cmake::stand_in() {
        return code;
    }
    if let Some(code) = fastgate_lang_rust::jobserver::stand_in_for_cargo() {
        return code;
    }
    if let Some(exit) = fastgate_run::verdict_cache::answer_inside() {
        return exit;
    }
    languages::register_lint();
    version::register();
    if let Err(error) = fastgate_exec::isolation::enter_held() {
        eprintln!("fastgate: the worker could not enter its allocation: {error}");
        return std::process::ExitCode::from(3);
    }
    fastgate_exec::process::native_case::dispatch().unwrap_or_else(frame::main)
}
