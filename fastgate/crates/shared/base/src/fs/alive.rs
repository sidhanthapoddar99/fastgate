//! Whether a run, or any other owner of a file, still lives. The owner makes the file and holds its
//! lock for as long as it lives. The system takes a lock back when the process that holds it ends,
//! however it ends. So the lock tells it with no process ID, which the system gives out again, and
//! with no clock. No program that the owner starts gets the lock, so one that outlives its run does
//! not keep it alive.
//!
//! ```text
//! let sign = Sign::of_life(path)?;      // the owner
//! match alive::owner(path)? {           // anyone else
//!     Owner::Lives => …, Owner::Gone => …, Owner::None => …
//! }
//! ```

use super::flock::{self, FileLock};
use std::fs::{File, TryLockError, remove_file, symlink_metadata};
use std::io;
use std::path::Path;

/// What a file says of its owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Lives,
    /// It ended and left the file.
    Gone,
    /// There is no such file, or its owner is removing it.
    None,
}

/// A file that says that its owner lives, until this value is dropped. The file stays then, and says
/// that the owner is gone. Whoever ends in good order removes the file first.
#[derive(Debug)]
pub struct Sign {
    _held: FileLock,
}

impl Sign {
    /// Makes the empty file at `path` and holds it. One that is there already is an error.
    ///
    /// For a moment the file is there and nobody holds it, so [`owner`] takes its owner for gone. A
    /// caller whose readers act on that makes the file and looks at it under one lock of their own.
    pub fn of_life(path: &Path) -> io::Result<Self> {
        let mut new = File::options();
        new.read(true).write(true).create_new(true);
        let file = flock::open_private(&mut new, path, NOT_PLAIN)?;
        match FileLock::past_looks(file) {
            Ok(held) => Ok(Self { _held: held }),
            Err(why) => {
                let _ = remove_file(path);
                Err(why.into())
            }
        }
    }
}

const NOT_PLAIN: &str = "the file of an owner is not a plain file";

/// What the file at `path` says of its owner. It makes no file. An error means that nobody can tell,
/// and each caller has to take that for the answer that is safe for it.
pub fn owner(path: &Path) -> io::Result<Owner> {
    let file = match flock::open_private(File::options().read(true), path, NOT_PLAIN) {
        Ok(file) => file,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(Owner::None),
        Err(why) => return Err(why),
    };
    // Shared, so two looks at once never take each other for an owner.
    match file.try_lock_shared() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(Owner::Lives),
        Err(TryLockError::Error(why)) => return Err(why),
    }
    let _look = FileLock::from_locked(file);
    // An owner that ends in good order removes the file and lets go of the lock after that.
    match symlink_metadata(path) {
        Ok(_) => Ok(Owner::Gone),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(Owner::None),
        Err(why) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_says_whether_its_owner_lives() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("run");
        let says = || owner(&path).expect("an answer");
        assert_eq!(says(), Owner::None);
        assert!(!path.exists(), "a look makes no file");
        let sign = Sign::of_life(&path).expect("held");
        assert_eq!((says(), says()), (Owner::Lives, Owner::Lives));
        let second = Sign::of_life(&path).expect_err("one file has one owner");
        assert_eq!(second.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(says(), Owner::Lives);
        drop(sign);
        assert_eq!((says(), says()), (Owner::Gone, Owner::Gone));
        remove_file(&path).expect("removed");
        assert_eq!(says(), Owner::None);
    }

    /// A look can open the file just before its owner removes it, and have the lock just after that.
    #[cfg(unix)]
    #[test]
    fn an_owner_that_ends_in_good_order_is_never_gone() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("run");
        let both = std::sync::Barrier::new(2);
        let rounds = 0..3_000;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in rounds.clone() {
                    let sign = Sign::of_life(&path).expect("held");
                    both.wait();
                    remove_file(&path).expect("removed");
                    drop(sign);
                    both.wait();
                }
            });
            let gone = rounds.clone().filter(|_| {
                both.wait();
                let says = owner(&path).expect("an answer");
                both.wait();
                says == Owner::Gone
            });
            assert_eq!(gone.count(), 0);
        });
    }

    /// A program that the owner started goes on after it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_that_outlives_the_owner_does_not_hold_its_file() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("run");
        let sign = Sign::of_life(&path).expect("held");
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("it starts");
        let open = std::fs::read_dir(format!("/proc/{}/fd", child.id())).expect("its files");
        let open = open.filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok());
        let has_it = open.into_iter().any(|file| file == path);
        drop(sign);
        let says = owner(&path).expect("an answer");
        child.kill().and_then(|()| child.wait()).expect("stopped");
        assert!(!has_it, "the program has the file open");
        assert_eq!(says, Owner::Gone);
    }
}
