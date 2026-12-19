//! The repository's merge lease: one landing at a time, machine-wide.
//!
//! It is a kernel file lock, so a waiter sleeps in the kernel until the holder ends, and the kernel
//! drops the lock when its holder dies, so a crash never leaves a stale lease. Whoever holds it writes
//! a line about itself to a file beside the lock, so a waiter can say what it waits for. A locked
//! file's bytes cannot be read on every platform, which is why that line has a file of its own.

use fastgate_base::fs::flock::{FileLock, open_lock_file};
use std::fs::TryLockError;
use std::io;
use std::path::{Path, PathBuf};

/// A held merge lease. Dropping it lets the next landing go.
#[derive(Debug)]
pub struct Lease {
    _lock: FileLock,
}

impl Lease {
    /// Takes the lease at `path`, the lock file of one repository. When another landing holds
    /// it, `waiting` gets that landing's line once, and this call waits until it ends.
    pub fn take(path: &Path, holder: &str, waiting: impl FnOnce(&str)) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let lock = match FileLock::try_exclusive(open_lock_file(path)?) {
            Ok(lock) => lock,
            Err(TryLockError::WouldBlock) => {
                let line = std::fs::read_to_string(holder_path(path)).unwrap_or_default();
                waiting(line.trim());
                FileLock::exclusive(open_lock_file(path)?)?
            }
            Err(TryLockError::Error(why)) => return Err(why),
        };
        // Written only while held, so the line always names the holder or an ended one.
        std::fs::write(holder_path(path), format!("{holder}\n"))?;
        Ok(Self { _lock: lock })
    }
}

/// The file beside the lock that names its holder.
fn holder_path(lock: &Path) -> PathBuf {
    let mut name = lock.as_os_str().to_owned();
    name.push(".holder");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_second_taker_waits_for_the_first_and_hears_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("merge").join("project.lock");
        let first = Lease::take(&path, "branch a", |_| panic!("nobody holds it")).unwrap();
        let (heard, hear) = mpsc::channel();
        let (took, taken) = mpsc::channel();
        let second = std::thread::spawn({
            let path = path.clone();
            move || {
                let lease = Lease::take(&path, "branch b", |line| {
                    heard.send(line.to_owned()).unwrap();
                })
                .unwrap();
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
        assert_eq!(
            std::fs::read_to_string(holder_path(&path)).unwrap(),
            "branch b\n"
        );
    }
}
