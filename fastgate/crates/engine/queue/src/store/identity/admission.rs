//! The machine-wide admission transaction.
use super::super::{Store, io, read_small};
use fastgate_base::fs::dir::Dir;
use fastgate_base::fs::file::{self, FileId};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

impl Store {
    /// The next number in the count of runs that registered, under the admission lock: `seq`,
    /// a number that only grows. A missing count starts at 1; one that cannot be read is an error,
    /// because a count started again would put new runs before old ones.
    pub(crate) fn next_seq(&self, _: &Admission) -> fastgate_diag::Result<u64> {
        let path = self.root.join("seq");
        let last: u64 = match read_small(&path)? {
            None => 0,
            Some(bytes) => std::str::from_utf8(&bytes)
                .ok()
                .and_then(|t| t.trim().parse().ok())
                .ok_or_else(|| {
                    Box::new(Diagnostic::error(
                        &code::UNREADABLE_ENTRY,
                        format!("{} does not hold a count", path.display()),
                    ))
                })?,
        };
        let next = last.checked_add(1).ok_or_else(|| {
            io(
                &path,
                "incremented",
                &std::io::Error::other("registration count exhausted"),
            )
        })?;
        let tmp = self.root.join(".seq.new");
        std::fs::write(&tmp, next.to_string()).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))?;
        Ok(next)
    }

    /// Takes the machine-wide admission lock, waiting for it. Every change to tickets, leases and
    /// marks happens under it. Two locks make it: the lock file, which every writer of this format
    /// takes, and then the format's own folder, which the queue pinned when it opened, so a lock
    /// file removed or replaced while one process holds it never lets a second process in, and a
    /// folder replaced since is an error. Both are opened without following a link or blocking.
    pub fn admission(&self) -> fastgate_diag::Result<Admission> {
        self.admission_until(Instant::now() + Duration::from_secs(10))
    }

    /// Optional work must not join the line behind another admission.
    pub fn try_admission(&self) -> fastgate_diag::Result<Admission> {
        let (file, held) = self.open_lock()?;
        let file =
            FileLock::try_exclusive(file).map_err(|e| io(&self.lock, "locked", &e.into()))?;
        if file::id_at(&self.lock).map_err(|e| io(&self.lock, "read", &e))? != held {
            return Err(io(
                &self.lock,
                "locked",
                &std::io::Error::other("the lock was replaced"),
            ));
        }
        let dir = FileLock::try_exclusive(self.open_admission_directory()?)
            .map_err(|e| io(&self.root, "locked", &e.into()))?;
        Ok(Admission { dir, file })
    }

    pub(crate) fn admission_for_start(
        &self,
        end: Option<Instant>,
    ) -> fastgate_diag::Result<Admission> {
        let limit = Instant::now() + Duration::from_secs(10);
        self.admission_until(end.map_or(limit, |end| end.min(limit)))
    }

    pub(crate) fn admission_until(&self, end: Instant) -> fastgate_diag::Result<Admission> {
        self.admission_until_checked(end, &|| Ok(()))
    }

    pub(crate) fn admission_until_checked(
        &self,
        end: Instant,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<Admission> {
        check()?;
        let file = self.lock_file(end, check)?;
        let dir = self.open_admission_directory()?;
        let dir = lock_until(dir, &self.root, end, check)?;
        Ok(Admission { dir, file })
    }

    /// The format's folder, opened without following a link, and checked to be the folder the
    /// queue pinned when it opened.
    fn open_admission_directory(&self) -> fastgate_diag::Result<File> {
        let dir = Dir::open(&self.root).map_err(|e| io(&self.root, "opened", &e))?;
        let id = dir.id().map_err(|e| io(&self.root, "read", &e))?;
        if Some(id) != self.pinned("") {
            let why = "it was moved or replaced since this fastgate opened the queue";
            return Err(io(&self.root, "locked", &std::io::Error::other(why)));
        }
        fastgate_base::fs::flock::folder_lock_file(dir).map_err(|e| io(&self.root, "opened", &e))
    }

    fn open_lock(&self) -> fastgate_diag::Result<(File, FileId)> {
        let path = &self.lock;
        let file = fastgate_base::fs::flock::open_lock_file_nonblocking(path)
            .map_err(|e| io(path, "opened", &e))?;
        let held = file.metadata().map_err(|e| io(path, "read", &e))?;
        if !held.is_file() {
            return Err(io(path, "opened", &std::io::ErrorKind::InvalidInput.into()));
        }
        let id = file::id_from_file(&file).map_err(|e| io(path, "read", &e))?;
        Ok((file, id))
    }

    /// The lock file, locked: the file that has the lock's name once it is held, so a waiter that
    /// locked a file since replaced takes the new one.
    fn lock_file(
        &self,
        end: Instant,
        check: &dyn Fn() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<FileLock> {
        let path = &self.lock;
        loop {
            let (file, held) = self.open_lock()?;
            let file = lock_until(file, path, end, check)?;
            // Gone or replaced since it was opened: take the file that has the name now. Any
            // other failure to look is an error, never a reason to try again forever.
            let named = match file::id_at(path) {
                Ok(id) => Some(id),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(io(path, "read", &e)),
            };
            if named == Some(held) {
                return Ok(file);
            }
        }
    }
}

fn lock_until(
    file: File,
    path: &Path,
    end: Instant,
    check: &dyn Fn() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<FileLock> {
    FileLock::exclusive_until(file, end, check, |e| {
        if e.kind() == std::io::ErrorKind::TimedOut {
            io(
                path,
                "locked",
                &std::io::Error::new(e.kind(), "admission lock deadline elapsed"),
            )
        } else {
            io(path, "locked", &e)
        }
    })
}

/// Proof that the caller holds both admission locks.
#[derive(Debug)]
pub struct Admission {
    dir: FileLock,
    file: FileLock,
}

impl Admission {
    /// End the transaction, even if a child still holds an inherited descriptor before exec.
    pub fn release(self) -> std::io::Result<()> {
        self.dir.unlock().and(self.file.unlock()).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_admission_releases_both_aliased_locks() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let held = store.admission().expect("first admission");
        let _file = held
            .file
            .file()
            .try_clone()
            .expect("duplicate the file lock");
        let _directory = held
            .dir
            .file()
            .try_clone()
            .expect("duplicate the directory lock");
        drop(held);
        store.admission().expect("both admission locks are free");
    }

    #[test]
    fn a_replaced_admission_lock_never_lets_a_second_process_in() {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let first = store.admission().expect("lock");
        let _inherited_directory = first
            .dir
            .file()
            .try_clone()
            .expect("duplicate lock descriptor");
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
        rx.recv_timeout(fastgate_base::test_wait::HUNG)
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

    // Only Unix has a FIFO to plant at the lock's name.
    #[cfg(all(test, unix))]
    mod fifo {
        use super::super::Store;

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
}
