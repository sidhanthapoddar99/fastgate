//! Opening a queue file safely. Every entry is opened once, without following a link and without
//! blocking, and must be a regular file; its lock is probed and its bytes read through that one
//! descriptor, with a bound. A link, a pipe or a device planted in the queue then fails at once
//! instead of stalling every project's admission, and an entry that goes between two looks is
//! simply gone.

use super::io;
use fastgate_base::bounded_io::MAX_BYTES;
use fastgate_base::fs::record_lock::{self, ProbeFault};
use fastgate_base::fs::regular::{self, Refused};
use std::fs::File;
use std::path::Path;
use std::time::SystemTime;

/// An entry opened for reading.
#[derive(Debug)]
pub(crate) struct Opened {
    pub file: File,
    pub modified: SystemTime,
}

/// Opens `path` for reading, or `None` when it is gone.
pub(crate) fn open(path: &Path) -> fastgate_diag::Result<Option<Opened>> {
    let name = path.to_path_buf();
    fastgate_base::bounded_io::with_deadline(move || Ok(open_now(&name)))
        .map_err(|e| io(path, "opened", &e))?
}

fn open_now(path: &Path) -> fastgate_diag::Result<Option<Opened>> {
    let file = match regular::open_unfollowed(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Ok(None),
        Err(Refused::NotRegular(_)) => {
            return Err(io(path, "opened", &not_regular("a link")));
        }
        Err(Refused::Failed(e)) => return Err(io(path, "opened", &e)),
        Err(Refused::TooLong) => unreachable!("an open reads nothing"),
    };
    let meta = file.metadata().map_err(|e| io(path, "read", &e))?;
    if !meta.is_file() || fastgate_base::fs::file::is_link(&meta) {
        return Err(io(path, "opened", &not_regular("not a regular file")));
    }
    let modified = meta.modified().map_err(|e| io(path, "read", &e))?;
    Ok(Some(Opened { file, modified }))
}

/// Whether someone holds the lock of an opened entry.
pub(crate) fn locked(opened: &Opened, path: &Path) -> fastgate_diag::Result<bool> {
    record_lock::held_by_another(&opened.file).map_err(|fault| match fault {
        ProbeFault::Unlock(e) => io(path, "unlocked", &e),
        ProbeFault::Lock(e) => io(path, "locked", &e),
    })
}

/// Opens the lock file at `path`, made if missing, never through a link.
pub(crate) fn open_lock(path: &Path) -> fastgate_diag::Result<File> {
    fastgate_base::fs::flock::open_lock_file(path).map_err(|e| io(path, "opened", &e))
}

/// The bytes of an opened entry, at most [`MAX_BYTES`].
pub(crate) fn read(opened: &Opened, path: &Path) -> fastgate_diag::Result<Vec<u8>> {
    read_bounded(opened, path, MAX_BYTES)
}

/// Reads a regular file through its checked descriptor up to a caller-specific byte limit.
pub(super) fn read_bounded(
    opened: &Opened,
    path: &Path,
    limit: usize,
) -> fastgate_diag::Result<Vec<u8>> {
    let file = opened
        .file
        .try_clone()
        .map_err(|e| io(path, "opened", &e))?;
    fastgate_base::bounded_io::with_deadline(move || {
        fastgate_base::bounded_io::bytes(&file, limit, fastgate_base::bounded_io::READ_TIMEOUT)
    })
    .map_err(|e| io(path, "read", &e))
}

/// Reads a small file the queue wrote, such as a sidecar, or `None` when it is gone.
pub(crate) fn read_small(path: &Path) -> fastgate_diag::Result<Option<Vec<u8>>> {
    match open(path)? {
        Some(opened) => read(&opened, path).map(Some),
        None => Ok(None),
    }
}

fn not_regular(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_link_a_pipe_and_an_oversized_file_are_refused_and_a_missing_one_is_gone() {
        let dir = tempfile::tempdir().expect("temp");
        let real = dir.path().join("real.json");
        std::fs::write(&real, b"{}").expect("write");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        assert!(open(&link).is_err(), "a link is refused");
        let fifo = dir.path().join("fifo.json");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .expect("fifo");
        assert!(open(&fifo).is_err(), "a pipe is refused without blocking");
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; MAX_BYTES + 1]).expect("write");
        let opened = open(&big).expect("opens").expect("exists");
        assert!(read(&opened, &big).is_err(), "an oversized file is refused");
        assert!(
            open(&dir.path().join("gone.json"))
                .expect("no error")
                .is_none()
        );
        let opened = open(&real).expect("opens").expect("exists");
        assert_eq!(read(&opened, &real).expect("reads"), b"{}");
        assert!(!locked(&opened, &real).expect("probes"));
    }
}
