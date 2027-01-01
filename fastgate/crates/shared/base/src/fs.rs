//! Files opened with care: only a regular file, never through a link and never blocking on a pipe;
//! bounded reads; atomic replacement; advisory locks released when their owner is done; whether the
//! owner of a file still lives; the era of a folder, which a full disk still lets anyone end; a lock on a record others read; a pinned folder whose entries are
//! named relative to it; the identity of a file or folder, read without following a link; an absolute
//! path reached one folder at a time, through the system's own links only; a folder whose entries are
//! looked at only beneath it; the clearing of a private folder tree, and of one that stays on one
//! volume where the kernel refuses no mount; the removal of a whole tree on
//! every platform; a folder this process made for itself; a link made the same way on every platform;
//! the memory disk an account keeps its short-lived files on; whether a full disk would end a process
//! that writes a mapped file; trying a file again that another process has for a moment;
//! and the rules the Windows layer follows.

pub mod alive;
pub mod atomic;
pub mod beneath;
pub mod claimed;
pub mod dir;
pub mod era;
pub mod erase;
pub mod file;
pub mod flock;
pub mod inspect;
pub mod link;
pub mod mapped;
#[cfg(target_os = "linux")]
pub mod memory;
#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
mod one_volume;
pub mod own_output;
pub mod patient;
#[cfg(unix)]
pub mod reach;
pub mod record_lock;
pub mod regular;
pub mod size;
#[cfg(target_os = "linux")]
pub mod tree;
pub mod upkeep;
pub mod windows_rules;

pub use beneath::Beneath;

use fastgate_diag::{Diagnostic, Location, codes::home as code};
use std::io;
use std::path::Path;

/// `FG5005`: `path` could not be `what` (read, created, flushed …), with the system's reason.
pub fn io_fault(path: &Path, what: &str, e: &io::Error) -> Box<Diagnostic> {
    Diagnostic::io(&code::HOME_IO, path, what, e)
        .at(Location::file(path))
        .boxed()
}
