//! The machine-wide admission transaction.
use super::super::{Store, StoreKind, io};
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

impl Store {
    /// Takes the machine-wide admission lock, waiting for it. Every change to tickets, leases and
    /// marks happens under it. Two locks make it: the lock file, which every writer of this format
    /// takes, and then the format's own folder, which the queue pinned when it opened, so a lock
    /// file removed or replaced while one process holds it never lets a second process in, and a
    /// folder replaced since is an error. Both are opened without following a link or blocking.
    pub fn admission(&self) -> fast_gate_diag::Result<Admission> {
        self.admission_until(Instant::now() + Duration::from_secs(10))
    }

    pub(crate) fn admission_for_start(
        &self,
        end: Option<Instant>,
    ) -> fast_gate_diag::Result<Admission> {
        let limit = Instant::now() + Duration::from_secs(10);
        self.admission_until(end.map_or(limit, |end| end.min(limit)))
    }

    /// The legacy lock serializes both queue layouts. Validate the selected layout on the
    /// caller's bounded reader after it owns the lock, so a stalled read cannot retain it.
    pub(crate) fn lock_for_lane(
        &self,
        cutoff: crate::bounded_io::MonotonicDeadline,
    ) -> fast_gate_diag::Result<Admission> {
        let end = cutoff.advisory(|| {}).ok_or_else(|| {
            io(
                &self.root,
                "locked",
                &std::io::ErrorKind::InvalidInput.into(),
            )
        })?;
        let legacy = match &self.kind {
            StoreKind::Jobs(ledger) => ledger.legacy_for_lock(),
            StoreKind::Legacy => self,
        };
        legacy.admission_until_checked(end, &|| {
            cutoff
                .time_left()
                .map(|_| ())
                .map_err(|e| io(&self.root, "locked", &e))
        })
    }

    pub(crate) fn admission_until(&self, end: Instant) -> fast_gate_diag::Result<Admission> {
        self.admission_until_checked(end, &|| Ok(()))
    }

    pub(crate) fn admission_until_checked(
        &self,
        end: Instant,
        check: &dyn Fn() -> fast_gate_diag::Result<()>,
    ) -> fast_gate_diag::Result<Admission> {
        if let StoreKind::Jobs(ledger) = &self.kind {
            return ledger.admission_until_checked(end, check);
        }
        check()?;
        let file = self.lock_file(end, check)?;
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = rustix::fs::open(&self.root, flags, rustix::fs::Mode::empty())
            .map_err(|e| io(&self.root, "opened", &e.into()))?;
        let stat = rustix::fs::fstat(&dir).map_err(|e| io(&self.root, "read", &e.into()))?;
        if Some((stat.st_dev, stat.st_ino)) != self.pinned("") {
            let why = "it was moved or replaced since this fast-gate opened the queue";
            return Err(io(&self.root, "locked", &std::io::Error::other(why)));
        }
        lock_until(&dir, &self.root, end, check)?;
        Ok(Admission { file, dir })
    }

    /// The lock file, locked: the file that has the lock's name once it is held, so a waiter that
    /// locked a file since replaced takes the new one.
    fn lock_file(
        &self,
        end: Instant,
        check: &dyn Fn() -> fast_gate_diag::Result<()>,
    ) -> fast_gate_diag::Result<File> {
        let path = &self.lock;
        loop {
            let file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC).bits() as i32)
                .open(path)
                .map_err(|e| io(path, "opened", &e))?;
            let held = file.metadata().map_err(|e| io(path, "read", &e))?;
            if !held.is_file() {
                return Err(io(path, "opened", &std::io::ErrorKind::InvalidInput.into()));
            }
            lock_until(&file, path, end, check)?;
            // Gone or replaced since it was opened: take the file that has the name now. Any
            // other failure to look is an error, never a reason to try again forever.
            let named = match std::fs::symlink_metadata(path) {
                Ok(m) => Some(m),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(io(path, "read", &e)),
            };
            if named.is_some_and(|m| m.dev() == held.dev() && m.ino() == held.ino()) {
                return Ok(file);
            }
        }
    }
}

fn lock_until(
    fd: impl rustix::fd::AsFd,
    path: &Path,
    end: Instant,
    check: &dyn Fn() -> fast_gate_diag::Result<()>,
) -> fast_gate_diag::Result<()> {
    use rustix::fs::FlockOperation::NonBlockingLockExclusive;
    use rustix::io::Errno;
    while Instant::now() < end {
        check()?;
        match rustix::fs::flock(&fd, NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(Errno::WOULDBLOCK | Errno::INTR) => {
                std::thread::sleep(
                    end.saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(5)),
                );
            }
            Err(e) => return Err(io(path, "locked", &e.into())),
        }
    }
    let e = std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "admission lock deadline elapsed",
    );
    Err(io(path, "locked", &e))
}

use rustix::fs::OFlags;
use std::os::unix::fs::OpenOptionsExt;

/// Proof that the caller holds both admission locks.
#[derive(Debug)]
pub struct Admission {
    file: File,
    dir: rustix::fd::OwnedFd,
}

impl Admission {
    /// End the transaction, even if a child still holds an inherited descriptor before exec.
    pub fn release(self) -> std::io::Result<()> {
        rustix::fs::flock(&self.dir, rustix::fs::FlockOperation::Unlock)?;
        self.file.unlock()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_admission_lock_never_lets_a_second_process_in() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let first = store.admission().expect("lock");
        let _inherited_directory = first.dir.try_clone().expect("duplicate lock descriptor");
        std::fs::remove_file(&store.lock).expect("remove");
        let (tx, rx) = std::sync::mpsc::channel();
        let other = store.clone();
        let waiter = std::thread::spawn(move || {
            let second = other.admission().expect("a new lock file is taken");
            tx.send(()).expect("sent");
            drop(second);
        });
        let early = rx.recv_timeout(std::time::Duration::from_millis(300));
        assert!(early.is_err(), "the second admission waits for the first");
        first.release().expect("release the first admission");
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("then it is let in");
        waiter.join().expect("the waiter");
    }

    #[test]
    fn a_stalled_admission_holder_returns_an_error_at_the_deadline() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let _first = store.admission().expect("lock");
        let d = store
            .admission_until(Instant::now() + Duration::from_millis(15))
            .expect_err("stalled holder");
        assert!(d.cause.contains("deadline"), "{d:?}");
    }

    #[test]
    fn a_fifo_in_the_admission_locks_place_is_refused_at_once() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let made = std::process::Command::new("mkfifo")
            .arg(&store.lock)
            .status();
        assert!(made.expect("mkfifo runs").success());
        assert!(store.admission().is_err(), "refused, not waited on");
    }
}
