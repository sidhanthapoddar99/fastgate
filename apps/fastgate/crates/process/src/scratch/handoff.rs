//! Transfer an exact retired worker's scratch to its coordinator for a final proof read.

use super::{LOCK, RootLock, Scratch, check_private, claim::Claim, runtime_root, scratch_runtime};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchIdentity(u64, u64);

impl Scratch {
    /// Leave this closed workload's original files for its coordinator. If nobody picks
    /// them up, ordinary recovery can remove them as soon as the owner lock is released.
    pub fn handoff(mut self) -> io::Result<ScratchIdentity> {
        if self.retain.load(Ordering::Relaxed) {
            return Err(unavailable());
        }
        let identity = identified(&self.path)?;
        self.transferred = true;
        Ok(identity)
    }

    /// Take over the exact original directory, after the worker's whole tree retired.
    /// A concurrent scratch sweep can win the handoff. A missing proof stays missing.
    pub fn receive_retired(run: &str, expected: ScratchIdentity) -> io::Result<Self> {
        let runtime = scratch_runtime()?;
        Self::receive_in(&runtime_root(&runtime)?, run, expected)
    }

    fn receive_in(root: &Path, run: &str, expected: ScratchIdentity) -> io::Result<Self> {
        let path = root.join(run);
        if path.parent() != Some(root) || path.file_name().is_none_or(|name| name != run) {
            return Err(unavailable());
        }
        let held = RootLock::try_take(root)?;
        held.covers(root)?;
        if identified(&path)? != expected {
            return Err(unavailable());
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path.join(LOCK))?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o777 != 0o600
        {
            return Err(unavailable());
        }
        let lock = Flock::lock(file, FlockArg::LockExclusiveNonblock)
            .map_err(|(_, why)| io::Error::from(why))?;
        Ok(Self {
            path,
            _lock: lock,
            retain: AtomicBool::new(false),
            transferred: false,
        })
    }
}

fn identified(path: &Path) -> io::Result<ScratchIdentity> {
    check_private(path)?;
    let meta = path.symlink_metadata()?;
    let id = (meta.dev(), meta.ino());
    if !Claim::read(path)?.is_some_and(|claim| claim.owns(id)) {
        return Err(unavailable());
    }
    Ok(ScratchIdentity(id.0, id.1))
}

fn unavailable() -> io::Error {
    io::Error::other("the original Rust proof scratch is unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_retired_producer_is_held_only_by_its_exact_coordinator() {
        let root = tempfile::tempdir_in("/dev/shm").unwrap();
        let scratch = Scratch::for_test(root.path(), "job");
        let producer = scratch.producer().unwrap().keep();
        std::fs::write(producer.join("witness"), b"held proof").unwrap();
        let expected = scratch.handoff().unwrap();
        let wrong = ScratchIdentity(expected.0, expected.1.wrapping_add(1));
        assert!(Scratch::receive_in(root.path(), "job", wrong).is_err());
        assert!(Scratch::receive_in(root.path(), "other", expected).is_err());
        let sweep = RootLock::take(root.path()).unwrap();
        assert!(Scratch::receive_in(root.path(), "job", expected).is_err());
        drop(sweep);
        let held = Scratch::receive_in(root.path(), "job", expected).unwrap();
        assert!(Scratch::receive_in(root.path(), "job", expected).is_err());
        super::super::sweep_existing(root.path(), &mut Vec::new(), super::super::open_run).unwrap();
        assert_eq!(
            std::fs::read(producer.join("witness")).unwrap(),
            b"held proof"
        );
        drop(held);
        assert!(!producer.exists());
        assert!(Scratch::receive_in(root.path(), "job", expected).is_err());
    }
}
