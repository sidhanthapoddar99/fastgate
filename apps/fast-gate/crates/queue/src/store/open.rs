//! Opening a queue file safely. Every entry is opened once, without following a link and without
//! blocking, and must be a regular file; its lock is probed and its bytes read through that one
//! descriptor, with a bound. A link, a pipe or a device planted in the queue then fails at once
//! instead of stalling every project's admission, and an entry that goes between two looks is
//! simply gone.

use super::io;
use rustix::fs::{Mode, OFlags};
use std::fs::{File, TryLockError};
use std::path::Path;
use std::time::SystemTime;

/// The most a queue record may hold. A real one is a few hundred bytes.
pub(super) const MAX_BYTES: usize = 1 << 20;

/// An entry opened for reading.
#[derive(Debug)]
pub(crate) struct Opened {
    pub file: File,
    pub modified: SystemTime,
}

/// Opens `path` for reading, or `None` when it is gone.
pub(crate) fn open(path: &Path) -> fast_gate_diag::Result<Option<Opened>> {
    let name = path.to_path_buf();
    crate::bounded_io::with_deadline(move || Ok(open_now(&name)))
        .map_err(|e| io(path, "opened", &e))?
}

fn open_now(path: &Path) -> fast_gate_diag::Result<Option<Opened>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => return Err(io(path, "opened", &not_regular("a link"))),
        Err(e) => return Err(io(path, "opened", &e.into())),
    };
    let file = File::from(fd);
    let meta = file.metadata().map_err(|e| io(path, "read", &e))?;
    if !meta.is_file() {
        return Err(io(path, "opened", &not_regular("not a regular file")));
    }
    let modified = meta.modified().map_err(|e| io(path, "read", &e))?;
    Ok(Some(Opened { file, modified }))
}

/// Whether someone holds the lock of an opened entry.
pub(crate) fn locked(opened: &Opened, path: &Path) -> fast_gate_diag::Result<bool> {
    match opened.file.try_lock_shared() {
        Ok(()) => {
            opened.file.unlock().map_err(|e| io(path, "unlocked", &e))?;
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(io(path, "locked", &e)),
    }
}

/// The bytes of an opened entry, at most [`MAX_BYTES`].
pub(crate) fn read(opened: &Opened, path: &Path) -> fast_gate_diag::Result<Vec<u8>> {
    read_bounded(opened, path, MAX_BYTES)
}

/// Reads a regular file through its checked descriptor up to a caller-specific byte limit.
pub(super) fn read_bounded(
    opened: &Opened,
    path: &Path,
    limit: usize,
) -> fast_gate_diag::Result<Vec<u8>> {
    let file = opened
        .file
        .try_clone()
        .map_err(|e| io(path, "opened", &e))?;
    crate::bounded_io::with_deadline(move || {
        crate::bounded_io::bytes(&file, limit, crate::bounded_io::READ_TIMEOUT)
    })
    .map_err(|e| io(path, "read", &e))
}

/// Reads a small file the queue wrote, such as a sidecar, or `None` when it is gone.
pub(crate) fn read_small(path: &Path) -> fast_gate_diag::Result<Option<Vec<u8>>> {
    match open(path)? {
        Some(opened) => read(&opened, path).map(Some),
        None => Ok(None),
    }
}

fn not_regular(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned())
}

#[cfg(test)]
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
            Mode::RUSR | Mode::WUSR,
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
