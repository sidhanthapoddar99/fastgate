//! What a run did to files that Git ignores and nothing declares.
//!
//! A pass is decided by two looks at the files a target counts. This module only covers the files
//! nobody named: a test may read one without saying so. inotify names no reader and no writer, so
//! what it sees can do two things only:
//! - a file opened during the run, present when watching began and unchanged since before then,
//!   is `stable`: the caller adds a content stamp, which can only make a pass harder to reuse;
//! - a file with a sign of a read (a read call, or the close of a read-only descriptor) that
//!   changed or vanished during the run is `changed`: the caller stores no pass. A rename or a
//!   link that puts another file at the name counts, because it moves that file's change time.
//!
//! An open alone is enough for `stable`, because a read through a mapping makes no read event. A
//! read sign is needed for `changed`, because a writer opens its file too, and a report written
//! again on every run must not cost the pass. A name new during the run is output or scratch and
//! costs nothing to the pass of the target, which made it. Only a caller that keeps the pass of one
//! test beside another asks for it (`came`). Change time decides "unchanged", never write time,
//! because copies and unpacked archives keep an old write time on new bytes. Nothing here ever
//! refuses: whatever cannot be watched is a `Gap`, which the caller shows once and which never
//! withholds a target's pass.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
};

pub const AVAILABLE: bool = cfg!(target_os = "linux");

/// Folders an observer watches at most. More than this is a gap, not a failure.
pub const FOLDERS: usize = 4096;

/// Folders a watch over a whole checkout takes at most, for a one-time audit of what a target
/// reads. It is far below the kernel's usual limit on watches per account, and more is a gap.
pub const WIDE: usize = 65_536;

/// Folders visited by a read audit, before and after choosing where to install watches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Folders {
    pub listed: usize,
    pub eligible: usize,
    pub watched: usize,
}

impl std::ops::AddAssign for Folders {
    fn add_assign(&mut self, other: Self) {
        self.listed += other.listed;
        self.eligible += other.eligible;
        self.watched += other.watched;
    }
}

#[derive(Debug, Default)]
pub struct Observed {
    /// Absolute paths. Opened, existed at arming, unchanged since before arming.
    pub stable: BTreeSet<PathBuf>,
    /// Absolute paths. Read, existed at arming, and changed or gone during the run. Another file
    /// renamed or linked to the name counts as changed, because that moves its change time.
    pub changed: BTreeSet<PathBuf>,
    /// Absolute paths. New files and folders of the watched folders, still there at the end. Who
    /// opened one is not seen. An audit and a watch on a single file tell none.
    pub came: BTreeSet<PathBuf>,
    /// A file counts as unchanged only when its change time is before this moment (Unix seconds,
    /// nanoseconds). The caller hashes the stable files and must check the same bound around its
    /// read.
    pub before: (i64, i64),
    pub gaps: Vec<Gap>,
    /// Read audits only. The empty path is the checkout itself, others are top-level folders.
    pub roots: BTreeMap<PathBuf, Folders>,
    /// Marked folders relative to the audit root, before the target started.
    /// The ordinary watch would stop here. An audit still looks inside.
    pub marked: BTreeSet<PathBuf>,
}

/// Why something was not observed. Each one is shown to a person once; none withholds the pass of a
/// target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gap {
    /// Watching could not start at all, so nothing was observed.
    Unavailable(String),
    /// One folder could not be listed or watched; the others still were.
    Folder { folder: PathBuf, why: String },
    /// The watch bound was reached. Only folders discovered so far can be counted.
    TooMany { bound: usize, more: usize },
    /// The wide walk stopped discovering folders before it could count them all.
    DiscoveryLimit,
    /// Some events never arrived, so an open or a read may have been missed.
    Lost(String),
}

impl fmt::Display for Gap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "cannot watch files for reads: {why}"),
            Self::Folder { folder, why } => write!(f, "cannot watch {}: {why}", folder.display()),
            Self::TooMany { bound, more } => write!(
                f,
                "the watch limit is {bound} folders and at least {more} more were not watched"
            ),
            Self::DiscoveryLimit => f.write_str(
                "reached the directory discovery limit, so folder counts are lower bounds",
            ),
            Self::Lost(why) => write!(f, "some file opens and reads were not seen: {why}"),
        }
    }
}

/// Watches the files that existed in some folders, from `arm` until `finish`.
pub struct Observer {
    #[cfg(target_os = "linux")]
    armed: linux::Armed,
}

/// What an observer watches: whole folders, and single files whose folder it watches for that one
/// name only, without listing or entering the folder.
#[derive(Clone, Copy)]
pub struct Watched<'a> {
    /// Absolute, real folder paths, entered and listed.
    pub roots: &'a [PathBuf],
    /// Absolute paths of single files. One that is not a regular file at arming is skipped.
    pub files: &'a [PathBuf],
    /// Which subfolders of a root not to enter or watch.
    pub prune: &'a dyn Fn(&Path) -> bool,
    /// Ordinary watches skip marked caches. An audit records them and continues.
    pub cache: Option<Marker<'a>>,
}

/// Folders that are watched with everything under them, or not at all when that is more than `bound`
/// folders, so that nobody has to guess which ones are watched. More is a gap.
#[derive(Clone, Copy)]
pub struct Together<'a> {
    /// Whether a folder is one of them. Nobody asks it of a folder below one.
    pub holds: &'a dyn Fn(&Path) -> bool,
    /// Which folders below one not to enter or watch, in the place of [`Watched::prune`].
    pub prune: &'a dyn Fn(&Path) -> bool,
    pub bound: usize,
}

/// A file whose name in a folder's listing asks `marks` whether the folder is a cache. A folder
/// without the name costs no question, so no file is opened for it.
#[derive(Clone, Copy)]
pub struct Marker<'a> {
    pub name: &'a str,
    pub marks: &'a dyn Fn(&Path) -> bool,
}

impl Observer {
    /// Never fails. With no root and no file it starts nothing.
    pub fn arm(watched: Watched<'_>) -> Self {
        Self::arm_bounded(watched, FOLDERS)
    }

    /// [`Observer::arm`] that takes the folders of `together` as one.
    #[cfg(target_os = "linux")]
    pub fn arm_together(watched: Watched<'_>, together: Together<'_>) -> Self {
        Self {
            armed: linux::Armed::arm(watched, FOLDERS, Some(together), false),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn arm_together(_: Watched<'_>, _: Together<'_>) -> Self {
        Self {}
    }

    /// [`Observer::arm`] that watches at most `bound` folders.
    #[cfg(target_os = "linux")]
    pub fn arm_bounded(watched: Watched<'_>, bound: usize) -> Self {
        Self {
            armed: linux::Armed::arm(watched, bound, None, false),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn arm_bounded(_: Watched<'_>, _: usize) -> Self {
        Self {}
    }

    /// Audit one checkout. Finish listing it before installing any watches.
    #[cfg(target_os = "linux")]
    pub fn arm_wide(watched: Watched<'_>) -> Self {
        Self {
            armed: linux::Armed::arm(watched, WIDE, None, true),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn arm_wide(_: Watched<'_>) -> Self {
        Self {}
    }

    pub fn finish(self) -> Observed {
        #[cfg(target_os = "linux")]
        return self.armed.finish();
        #[cfg(not(target_os = "linux"))]
        return Observed::default();
    }
}

#[cfg(target_os = "linux")]
mod drain;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod table;
#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(target_os = "linux")]
mod walk;

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::{AVAILABLE, Observer, Watched};

    #[test]
    fn elsewhere_observes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "a").unwrap();
        let observer = Observer::arm(Watched {
            roots: &[dir.path().to_path_buf()],
            files: std::slice::from_ref(&file),
            prune: &|_| false,
            cache: None,
        });
        std::fs::read(&file).unwrap();
        let observed = observer.finish();
        const { assert!(!AVAILABLE) };
        assert!(observed.stable.is_empty() && observed.changed.is_empty());
        assert!(observed.gaps.is_empty());
    }
}
