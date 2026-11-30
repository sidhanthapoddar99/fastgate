//! The machine-wide admission transaction.
use super::super::{Store, StoreKind, identity, io};
use crate::bounded_io::{self, MonotonicDeadline};
use rustix::fs::{FlockOperation, OFlags};
use rustix::io::Errno;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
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

    /// Take admission after the lane is reserved. Only the caller can own the machine flocks
    /// while the lock names are inspected. A late reader has no authority over either lock.
    pub(crate) fn lock_for_lane(
        &self,
        cutoff: MonotonicDeadline,
    ) -> fast_gate_diag::Result<HeldAdmission> {
        let legacy = match &self.kind {
            StoreKind::Jobs(ledger) => ledger.legacy_for_lock(),
            StoreKind::Legacy => self,
        };
        let store = legacy.clone();
        let (file, dir, locked_file) =
            bounded_io::read_before(cutoff, move || Ok(store.prepare_admission()))
                .map_err(|e| io(&legacy.root, "opened for admission", &e))??;

        let guard = HeldAdmission(Some(Admission { file, dir }));
        guard
            .get()
            .acquire(cutoff)
            .map_err(|e| io(&legacy.root, "locked for admission", &e))?;

        let store = legacy.clone();
        #[cfg(test)]
        let stall = bounded_io::stalls::take(bounded_io::stalls::Point::AdmissionIdentity);
        bounded_io::read_before(cutoff, move || {
            #[cfg(test)]
            bounded_io::stalls::hold(stall);
            cutoff.time_left()?;
            Ok(store.check_admission_names(locked_file))
        })
        .map_err(|e| io(&legacy.root, "verified under admission", &e))??;
        Ok(guard)
    }

    fn prepare_admission(&self) -> fast_gate_diag::Result<(File, rustix::fd::OwnedFd, (u64, u64))> {
        let (file, held) = self.open_lock()?;
        let dir = self.open_admission_directory()?;
        Ok((file, dir, (held.dev(), held.ino())))
    }

    fn check_admission_names(&self, file: (u64, u64)) -> fast_gate_diag::Result<()> {
        if identity(&self.lock)? == file && Some(identity(&self.root)?) == self.pinned("") {
            return Ok(());
        }
        let e = std::io::Error::other("the admission lock or directory was replaced");
        Err(io(&self.root, "locked", &e))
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
        let dir = self.open_admission_directory()?;
        lock_until(&dir, &self.root, end, check)?;
        Ok(Admission { file, dir })
    }

    fn open_admission_directory(&self) -> fast_gate_diag::Result<rustix::fd::OwnedFd> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let dir = rustix::fs::open(&self.root, flags, rustix::fs::Mode::empty())
            .map_err(|e| io(&self.root, "opened", &e.into()))?;
        let stat = rustix::fs::fstat(&dir).map_err(|e| io(&self.root, "read", &e.into()))?;
        if Some((stat.st_dev, stat.st_ino)) != self.pinned("") {
            let why = "it was moved or replaced since this fast-gate opened the queue";
            return Err(io(&self.root, "locked", &std::io::Error::other(why)));
        }
        Ok(dir)
    }

    fn open_lock(&self) -> fast_gate_diag::Result<(File, std::fs::Metadata)> {
        let path = &self.lock;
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
        Ok((file, held))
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
            let (file, held) = self.open_lock()?;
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

/// Proof that the caller holds both admission locks.
#[derive(Debug)]
pub struct Admission {
    file: File,
    dir: rustix::fd::OwnedFd,
}

impl Admission {
    // The queue lives on a local filesystem. Acquire only already opened descriptors here.
    // Contention on the directory must release the first flock before another attempt.
    fn acquire(&self, cutoff: MonotonicDeadline) -> std::io::Result<()> {
        loop {
            let left = cutoff.time_left()?;
            if try_flock(&self.file)? {
                if try_flock(&self.dir)? {
                    return Ok(());
                }
                self.file.unlock()?;
            }
            std::thread::sleep(left.min(Duration::from_millis(5)));
        }
    }

    /// End the transaction, even if a child still holds an inherited descriptor before exec.
    pub fn release(self) -> std::io::Result<()> {
        let dir =
            rustix::fs::flock(&self.dir, FlockOperation::Unlock).map_err(std::io::Error::from);
        dir.and(self.file.unlock())
    }
}

fn try_flock(fd: impl rustix::fd::AsFd) -> std::io::Result<bool> {
    match rustix::fs::flock(fd, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(Errno::WOULDBLOCK | Errno::INTR) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Owned transaction for protected startup, including release when a bounded check returns early.
pub(crate) struct HeldAdmission(Option<Admission>);

impl HeldAdmission {
    pub(crate) fn get(&self) -> &Admission {
        self.0.as_ref().expect("held admission")
    }

    pub(crate) fn release(mut self) -> std::io::Result<()> {
        self.0.take().expect("held admission").release()
    }
}

impl Drop for HeldAdmission {
    fn drop(&mut self) {
        if let Some(admission) = self.0.take() {
            let _ = admission.release();
        }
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
