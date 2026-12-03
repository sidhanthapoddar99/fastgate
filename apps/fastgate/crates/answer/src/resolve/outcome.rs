//! What one lookup gives: the steps it took and how it ended.

use crate::{Refused, Stamp};
use rustix::io::Errno;
use std::path::PathBuf;

/// Whether a link in the last component is followed, as `stat` and `open` do, or answered itself,
/// as `lstat`, `readlink` and `O_NOFOLLOW` do. A link before the last component is always followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastLink {
    Follow,
    Stop,
}

/// One component the lookup passed through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// A component walked through: a folder, or the object whose next lookup then failed with
    /// `ENOTDIR`.
    Enter { label: PathBuf, stamp: Stamp },
    /// A symbolic link crossed, with its raw target.
    Link {
        label: PathBuf,
        stamp: Stamp,
        target: Vec<u8>,
    },
}

/// How the lookup ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The path names this object.
    Found { label: PathBuf, stamp: Stamp },
    /// Looking up `label` failed with `errno`, the first component that failed. `ENOENT` means
    /// absent; any other errno is the kernel's refusal, for the caller to judge. The last name of
    /// `label` is `.` or `..` when the folder before it could not be searched.
    Missing { label: PathBuf, errno: Errno },
    /// The path leaves the root, by `..` at the root or by a link to an absolute target. `rest`
    /// is the remaining path, absolute, for the caller to resolve under another root with
    /// [`Root::resolve_after`](crate::Root::resolve_after), and `hops` the links followed so far, which count toward the
    /// kernel's limit there too.
    Escaped { rest: PathBuf, hops: u32 },
    /// The lookup reached `label`, the root of another mount, which this root never answers
    /// below. `rest` is what remains of the path below that mount's root, relative, for the
    /// caller to resolve under a root pinned there with
    /// [`Root::resolve_mount_after`](crate::Root::resolve_mount_after) and the same `hops`.
    /// Only that opt-in resolver produces this variant.
    Crossed {
        label: PathBuf,
        rest: PathBuf,
        hops: u32,
    },
    /// No answer at `label`: a forbidden name, which is never opened, or an object whose stamp
    /// could not be taken.
    Refused { label: PathBuf, why: Refused },
}

/// The steps of one lookup and how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub steps: Vec<Step>,
    pub end: End,
}
