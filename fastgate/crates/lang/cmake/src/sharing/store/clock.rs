//! The file system's own clock, what tells one state of a file from another, and the rule that
//! says a file was written before a moment.

use serde::{Deserialize, Serialize};
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// A file system that keeps whole seconds writes a time with no nanoseconds, and its file may have
/// been written this many seconds after it.
const COARSE: i64 = 2;

/// A moment as a file's time gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Time {
    pub secs: i64,
    pub nanos: i64,
}

impl Time {
    /// Whether a file with this time was surely written before `moment`. An equal time is not
    /// before, because one tick of the clock stamps every write in it.
    pub(crate) fn before(self, moment: Self) -> bool {
        match self.nanos {
            0 => {
                Self {
                    secs: self.secs + COARSE,
                    nanos: 0,
                } < moment
            }
            _ => self < moment,
        }
    }
}

/// One state of a file: a write changes its ctime, and so does a rename onto its name or a tool
/// that sets its mtime back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Identity {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: Time,
    pub ctime: Time,
}

impl Identity {
    pub(crate) fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime: Time {
                secs: meta.mtime(),
                nanos: meta.mtime_nsec(),
            },
            ctime: Time {
                secs: meta.ctime(),
                nanos: meta.ctime_nsec(),
            },
        }
    }

    /// Whether nothing changed the file at or after `moment`.
    pub(crate) fn settled(&self, moment: Time) -> bool {
        self.mtime.before(moment) && self.ctime.before(moment)
    }
}

/// The moment now, by the clock that stamps the files of `dir`: a file written later gets this
/// time or a later one.
pub(crate) fn now(dir: &Path) -> io::Result<Time> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("now.{}.{n}", std::process::id()));
    let file = fs::File::create(&path)?;
    let meta = file.metadata();
    let _ = fs::remove_file(&path);
    Ok(Identity::of(&meta?).mtime)
}

#[cfg(test)]
mod tests;
