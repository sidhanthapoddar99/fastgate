//! The home's wrong-kind diagnostic, built in one place so every message reads the same. An I/O
//! failure is `fastgate_base::fs::io_fault`.

use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::path::Path;

/// `FG5008`: `path` is `what`, the wrong kind of entry for its place in the home.
pub fn wrong_kind(path: &Path, what: &str) -> Box<Diagnostic> {
    Diagnostic::error(&code::WRONG_KIND, format!("{} is {what}", path.display()))
        .at(Location::file(path))
        .boxed()
}
