//! A panic is caught, reported as `FG1900` with how to report it, and exits 70, so a crash never
//! looks like a failing check (1) or a cargo failure (101).

use fast_gate_diag::{Diagnostic, codes::cli as code};
use std::panic::PanicHookInfo;
use std::sync::Mutex;

static LAST: Mutex<Option<String>> = Mutex::new(None);

/// Replaces the default hook, which would print a Rust backtrace hint an agent cannot act on. With
/// `RUST_BACKTRACE` set, the default hook runs too, for whoever debugs fast-gate itself.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(mut last) = LAST.lock() {
            *last = Some(describe(info));
        }
        if std::env::var_os("RUST_BACKTRACE").is_some() {
            default(info);
        }
    }));
}

fn describe(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_owned());
    match info.location() {
        Some(at) => format!("{message} (at {}:{})", at.file(), at.line()),
        None => message,
    }
}

/// The diagnostic for the last panic the hook saw.
pub fn diagnostic() -> Diagnostic {
    let what = LAST
        .lock()
        .ok()
        .and_then(|mut last| last.take())
        .unwrap_or_else(|| "a panic the hook did not see".to_owned());
    let version = env!("CARGO_PKG_VERSION");
    let repo = env!("CARGO_PKG_REPOSITORY");
    let report = if repo.is_empty() {
        "report it to the fast-gate maintainers with this message, the command line and the output of `fast-gate --version`".to_owned()
    } else {
        format!(
            "report it at {repo}/issues with this message, the command line and the output of `fast-gate --version`"
        )
    };
    Diagnostic::error(&code::PANIC, format!("fast-gate {version} crashed: {what}"))
        .note("this is a bug in fast-gate, not a result of your checks; nothing it was asked to check is known to pass")
        .note(report)
}
