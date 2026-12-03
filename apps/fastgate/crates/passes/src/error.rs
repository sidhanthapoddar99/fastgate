//! The store's diagnostics, built in one place so every message reads the same.

use fastgate_diag::{Diagnostic, Location, codes::home as code};
use rustix::io::Errno;
use std::fmt::Display;
use std::io;
use std::path::Path;

/// `FG5020`: `path` could not be `what` (read, listed, written …), with the system's reason.
pub(crate) fn io(path: &Path, what: &str, e: &io::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::PASS_STORE_IO,
            format!("{} could not be {what}: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

/// `FG5021`: the store's layout at `path` is broken in the way `why` says.
pub(crate) fn damaged(path: &Path, why: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::PASS_STORE_DAMAGED,
            format!("{}: {why}", path.display()),
        )
        .at(Location::file(path)),
    )
}

/// `FG5022`: a pass was not stored, because its parts disagree in the way `why` says.
pub(crate) fn not_stored(why: impl Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::PASS_NOT_STORED,
        format!("the pass was not stored: {why}"),
    ))
}

/// Names the path and the operation of a failed system call.
pub(crate) trait At<T> {
    fn at(self, path: &Path, what: &str) -> fastgate_diag::Result<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path, what: &str) -> fastgate_diag::Result<T> {
        self.map_err(|e| {
            // A missing entry, a link or a file where a folder belongs is a store changed by
            // something other than fastgate, not a fault of the system, so it reads as damage.
            let shape = [Errno::NOENT, Errno::LOOP, Errno::NOTDIR, Errno::XDEV]
                .iter()
                .any(|errno| e.raw_os_error() == Some(errno.raw_os_error()));
            if shape {
                damaged(path, &format!("could not be {what}: {e}"))
            } else {
                io(path, what, &e)
            }
        })
    }
}
