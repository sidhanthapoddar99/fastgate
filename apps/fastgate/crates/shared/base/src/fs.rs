//! Files opened with care: only a regular file, never through a link and never blocking on a pipe;
//! bounded reads; atomic replacement; advisory locks released when their owner is done; a lock on
//! a record others read; a pinned folder whose entries are named relative to it; the identity of a
//! file or folder, read without following a link; and the rules the Windows layer follows.

pub mod atomic;
pub mod dir;
pub mod file;
pub mod flock;
pub mod inspect;
pub mod record_lock;
pub mod regular;
pub mod windows_rules;

use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::io;
use std::path::Path;

/// `FG5005`: `path` could not be `what` (read, created, flushed …), with the system's reason.
pub fn io_fault(path: &Path, what: &str, e: &io::Error) -> Box<Diagnostic> {
    Diagnostic::io(&code::HOME_IO, path, what, e)
        .at(Location::file(path))
        .boxed()
}
