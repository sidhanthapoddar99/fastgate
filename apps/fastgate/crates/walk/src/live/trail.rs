//! What one lookup met on the live tree, by absolute path, each place with the anchor whose mount
//! answered it.

use fastgate_answer::Stamp;
use rustix::io::Errno;
use std::path::{Path, PathBuf};

/// A place the walk saw, and the index of the pinned mount that answered it.
#[derive(Clone, Debug)]
pub(crate) struct Spot {
    pub path: PathBuf,
    pub anchor: usize,
}

#[derive(Clone, Debug)]
pub(crate) enum Step {
    /// A folder walked through, or the object whose next lookup then failed with `ENOTDIR`.
    Enter { spot: Spot, stamp: Stamp },
    /// A symbolic link crossed, with its raw target.
    Link {
        spot: Spot,
        stamp: Stamp,
        target: Vec<u8>,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum Ending {
    /// The path names this object.
    Found { spot: Spot, stamp: Stamp },
    /// Looking up this place failed with `errno`, the first component that failed.
    Missing { spot: Spot, errno: Errno },
}

impl Ending {
    pub fn path(&self) -> &Path {
        match self {
            Self::Found { spot, .. } | Self::Missing { spot, .. } => &spot.path,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Trail {
    pub steps: Vec<Step>,
    pub end: Ending,
}

impl Trail {
    /// Whether the lookup failed with `ENOTDIR` on an object it had already walked into, as a
    /// trailing `/`, `.` or `..` after a file does. The object's kind decides that error, so the
    /// object itself is the answer, not a denied name.
    pub fn blocking_object(&self) -> Option<&Spot> {
        match (&self.end, self.steps.last()) {
            (Ending::Missing { spot, errno }, Some(Step::Enter { spot: last, stamp }))
                if *errno == Errno::NOTDIR
                    && stamp.kind() != fastgate_answer::Kind::Directory
                    && spot.path.starts_with(&last.path) =>
            {
                Some(last)
            }
            _ => None,
        }
    }
}
