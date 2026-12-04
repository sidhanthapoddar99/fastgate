//! The marks: `refused/<K>` refuses a strong key, `quarantine/<W>` stops a recipe, and each
//! attempt of a recipe writes a begin before it runs and an end once its outcome is durable. Every
//! mark is a file made once by an exclusive create and flushed with its folder, and none is removed
//! while its generation lives, so a reader needs no lock: a mark it saw is still there later.

mod attempt;
mod cut;

pub use attempt::{Attempt, Attempts};
pub use cut::MarkCut;

use crate::Store;
use crate::disk::layout::digest_name;
use crate::disk::{Folder, file};
use crate::error::At;
use fastgate_tree::Digest;

/// The longest reason a quarantine keeps.
const MAX_REASON: usize = 1024;

impl Store {
    /// Refuses `key` for the life of the generation. A failing run writes this before its
    /// attempt's end, so a reader that sees the end sees the refusal too. Returns whether this call
    /// made the mark; it is durable once this returns either way.
    pub fn refuse(&self, key: &Digest) -> fastgate_diag::Result<bool> {
        let folder = &self.live.refused;
        let name = digest_name(key.as_bytes());
        self.write_mark(folder, &name, b"")
    }

    /// Quarantines recipe `weak` for the life of the generation, keeping `reason` for a person.
    pub fn quarantine(&self, weak: &Digest, reason: &str) -> fastgate_diag::Result<bool> {
        let folder = &self.live.quarantine;
        let name = digest_name(weak.as_bytes());
        let reason = &reason.as_bytes()[..reason.len().min(MAX_REASON)];
        self.write_mark(folder, &name, reason)
    }

    fn write_mark(&self, folder: &Folder, name: &str, bytes: &[u8]) -> fastgate_diag::Result<bool> {
        let path = folder.join(name);
        let opened = {
            let _marks = self.lock_marks()?;
            file::open_mark(folder, name).at(&path, "created")?
        };
        file::finish_mark(folder, name, bytes, opened).at(&path, "written")
    }

    // Reopen the pinned folder for an independent lock. A derived pass holds this
    // barrier from its final mark cut until its segment name becomes visible.
    pub(crate) fn lock_marks(&self) -> fastgate_diag::Result<Folder> {
        use rustix::fs::{FlockOperation, flock};
        let anchor = &self.live.refused;
        let guard = anchor
            .child(".")
            .at(anchor.path(), "opened for the mark lock")?;
        loop {
            match flock(guard.fd(), FlockOperation::LockExclusive) {
                Ok(()) => return Ok(guard),
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(std::io::Error::from(error)).at(anchor.path(), "locked"),
            }
        }
    }

    pub fn is_refused(&self, key: &Digest) -> fastgate_diag::Result<bool> {
        let folder = &self.live.refused;
        let name = digest_name(key.as_bytes());
        folder.has(&name).at(&folder.join(&name), "read")
    }

    pub fn is_quarantined(&self, weak: &Digest) -> fastgate_diag::Result<bool> {
        let folder = &self.live.quarantine;
        let name = digest_name(weak.as_bytes());
        folder.has(&name).at(&folder.join(&name), "read")
    }
}
