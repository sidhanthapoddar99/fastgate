//! The home's two common diagnostics, built in one place so every message reads the same.

use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::path::Path;

/// `FG5005`: `path` could not be `what` (read, created, flushed …), with the system's reason.
pub fn io(path: &Path, what: &str, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::HOME_IO,
            format!("{} could not be {what}: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

/// `FG5008`: `path` is `what`, the wrong kind of entry for its place in the home.
pub fn wrong_kind(path: &Path, what: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(&code::WRONG_KIND, format!("{} is {what}", path.display()))
            .at(Location::file(path)),
    )
}
