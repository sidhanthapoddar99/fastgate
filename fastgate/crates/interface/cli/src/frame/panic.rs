//! A panic is reported as `FG1900` with how to report it, and exits 70, so a crash never looks like
//! a failing check (1) or a cargo failure (101).
//!
//! The hook records every panic, on any thread. While the frame guards a command, the frame reports
//! them after the command returns, so a panic on another thread is not lost. Outside the guard
//! nobody else would report it, so the hook prints it and exits 70 itself. Under `--json` the details
//! go only into the diagnostic, so stdout stays one document and stderr stays empty.

use super::emit;
use super::exits::PANIC_EXIT;
use fastgate_diag::{Diagnostic, codes::cli as code};
use std::ffi::OsStr;
use std::panic::{PanicHookInfo, UnwindSafe};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static GUARDED: AtomicBool = AtomicBool::new(false);
static JSON: AtomicBool = AtomicBool::new(false);

/// Sets the output mode a panic is reported in.
pub(super) fn set_json(json: bool) {
    JSON.store(json, Ordering::SeqCst);
}

pub(super) fn json() -> bool {
    JSON.load(Ordering::SeqCst)
}

/// Replaces the default hook, whose text an agent cannot act on and which would break a JSON
/// document. With `RUST_BACKTRACE` set to anything but `0`, and only in text mode, Rust's own hook
/// runs too, for whoever debugs fastgate itself.
pub(super) fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let what = describe(info);
        if let Ok(mut all) = PANICS.lock() {
            all.push(what.clone());
        }
        if chain_default(json(), std::env::var_os("RUST_BACKTRACE").as_deref()) {
            default(info);
        }
        if !GUARDED.load(Ordering::SeqCst) {
            let printed = emit::failed(json(), "", &[diagnostic(&what)], PANIC_EXIT);
            emit::write(&printed);
            std::process::exit(i32::from(PANIC_EXIT));
        }
    }));
}

/// Whether Rust's own hook also runs: never under `--json`, and only when backtraces are on.
pub(super) fn chain_default(json: bool, backtrace: Option<&OsStr>) -> bool {
    !json && backtrace.is_some_and(|v| !v.is_empty() && v != "0")
}

/// Runs `f` under the guard. Returns its value, or `None` when it panicked, and one diagnostic per
/// panic seen on any thread while it ran.
pub(super) fn guard<T>(f: impl FnOnce() -> T + UnwindSafe) -> (Option<T>, Vec<Diagnostic>) {
    GUARDED.store(true, Ordering::SeqCst);
    let value = std::panic::catch_unwind(f).ok();
    let seen: Vec<String> = PANICS
        .lock()
        .map(|mut all| std::mem::take(&mut *all))
        .unwrap_or_default();
    GUARDED.store(false, Ordering::SeqCst);
    let mut diags: Vec<Diagnostic> = seen.iter().map(|w| diagnostic(w)).collect();
    if value.is_none() && diags.is_empty() {
        diags.push(diagnostic("a panic the hook did not see"));
    }
    (value, diags)
}

fn describe(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_owned());
    let thread = std::thread::current();
    let on = match thread.name() {
        Some("main") => String::new(),
        Some(name) => format!(", on thread `{name}`"),
        None => ", on an unnamed thread".to_owned(),
    };
    match info.location() {
        Some(at) => format!("{message} (at {}:{}{on})", at.file(), at.line()),
        None => format!("{message}{on}"),
    }
}

/// The diagnostic for one panic, described by `what`.
pub(super) fn diagnostic(what: &str) -> Diagnostic {
    let version = crate::version::shown();
    let repo = env!("CARGO_PKG_REPOSITORY");
    let report = if repo.is_empty() {
        "report it to the fastgate maintainers with this message, the command line and the output of `fastgate --version`".to_owned()
    } else {
        format!(
            "report it at {repo}/issues with this message, the command line and the output of `fastgate --version`"
        )
    };
    Diagnostic::error(&code::PANIC, format!("fastgate {version} crashed: {what}"))
        .note("this is a bug in fastgate, not a result of your checks; nothing it was asked to check is known to pass")
        .note(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rusts_hook_runs_only_in_text_mode_with_backtraces_on() {
        assert!(chain_default(false, Some(OsStr::new("1"))));
        assert!(chain_default(false, Some(OsStr::new("full"))));
        assert!(!chain_default(false, Some(OsStr::new("0"))));
        assert!(!chain_default(false, Some(OsStr::new(""))));
        assert!(!chain_default(false, None));
        assert!(!chain_default(true, Some(OsStr::new("1"))));
    }
}
