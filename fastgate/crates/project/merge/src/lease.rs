//! The repository's merge lease: one landing at a time.
//!
//! The lock file lives in the repository's common git folder, so every worktree of a repository,
//! under any fastgate home and any project ID, takes the same one, and two clones never wait on
//! each other. It is a kernel file lock: a waiter sleeps in the kernel until the holder ends, and
//! the kernel drops the lock when its holder dies, so a crash never leaves a stale lease. The
//! holder writes a line about itself beside the lock, so a waiter can say what it waits for. That
//! line is only information: a link, a pipe or a write error there never stops a landing.

use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::{atomic, regular};
use std::fs::TryLockError;
use std::io;
use std::path::{Path, PathBuf};

/// The lock's name in the common git folder.
const LOCK: &str = "fastgate-merge.lock";

/// The holder line's name beside it.
const HOLDER: &str = "fastgate-merge.holder";

/// The longest holder line a waiter reads.
const LONGEST: usize = 512;

/// A held merge lease. Dropping it lets the next landing go.
#[derive(Debug)]
pub struct Lease {
    lock: FileLock,
}

/// The lease's lock file for the repository whose common git folder is `common`.
pub(crate) fn path(common: &Path) -> PathBuf {
    common.join(LOCK)
}

impl Lease {
    /// Takes the lease of the repository whose common git folder is `common`. When another
    /// landing holds it, `waiting` gets that landing's line once, and this call waits until it
    /// ends. The holder writes its own line with [`Lease::announce`] once it checked the lease is
    /// still the lock at its path, so a lease that went stale never names itself.
    pub fn take(common: &Path, waiting: impl FnOnce(&str)) -> io::Result<Self> {
        let lock = match FileLock::try_exclusive(open_lock_file(&path(common))?) {
            Ok(lock) => lock,
            Err(TryLockError::WouldBlock) => {
                waiting(&read_holder(common));
                FileLock::exclusive_or_stop(open_lock_file(&path(common))?)?
            }
            Err(TryLockError::Error(why)) => return Err(why),
        };
        Ok(Self { lock })
    }

    /// Writes `holder` as the line a waiter reads. Written only while held, so the line names the
    /// holder or one that ended.
    pub fn announce(&self, common: &Path, holder: &str) {
        let _ = atomic::write_unflushed(&common.join(HOLDER), format!("{holder}\n").as_bytes());
    }

    /// The held lock, for a git writer to hold until it ends.
    pub fn lock(&self) -> &FileLock {
        &self.lock
    }
}

/// The holder's line, or nothing when it cannot be read as a small regular file.
fn read_holder(common: &Path) -> String {
    match regular::read(&common.join(HOLDER), LONGEST) {
        Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).trim().to_owned(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// The lease, taken and announced as `holder`.
    fn announced(common: &Path, holder: &str, waiting: impl FnOnce(&str)) -> Lease {
        let lease = Lease::take(common, waiting).unwrap();
        lease.announce(common, holder);
        lease
    }

    #[test]
    fn a_second_taker_waits_for_the_first_and_hears_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path();
        let first = announced(common, "branch a", |_| panic!("nobody holds it"));
        let (heard, hear) = mpsc::channel();
        let (took, taken) = mpsc::channel();
        let second = std::thread::spawn({
            let common = common.to_owned();
            move || {
                let lease = announced(&common, "branch b", |line| {
                    heard.send(line.to_owned()).unwrap();
                });
                took.send(()).unwrap();
                lease
            }
        });
        assert_eq!(hear.recv().unwrap(), "branch a");
        assert!(
            taken.try_recv().is_err(),
            "the second waits while the first holds it"
        );
        drop(first);
        taken.recv().unwrap();
        drop(second.join().unwrap());
        assert_eq!(read_holder(common), "branch b");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_a_pipe_at_the_holder_line_neither_writes_through_nor_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let common = dir.path();
        let sentinel = dir.path().join("sentinel");
        std::fs::write(&sentinel, "keep\n").unwrap();
        std::os::unix::fs::symlink(&sentinel, common.join(HOLDER)).unwrap();
        let held = announced(common, "branch a", |_| panic!("nobody holds it"));
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "keep\n");
        drop(held);
        let _ = std::fs::remove_file(common.join(HOLDER));
        let made = std::process::Command::new("mkfifo")
            .arg(common.join(HOLDER))
            .status()
            .unwrap();
        assert!(made.success());
        assert_eq!(read_holder(common), "", "a pipe is no line, and no wait");
        drop(announced(common, "branch b", |_| {}));
    }
}
