//! Opening a file in a shared folder with care, because such a folder may hold anything: only a
//! regular file is opened, never through a link and never blocking on a pipe, and at most a bounded
//! number of bytes is read.

use super::file;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// Why a file could not be used.
#[derive(Debug)]
pub enum Refused {
    /// A link, a folder, a pipe, a socket or a device: what it is, in words.
    NotRegular(&'static str),
    /// Longer than the caller's limit.
    TooLong,
    /// The system refused.
    Failed(io::Error),
}

/// Opens `path` when it is a regular file. `None` means nothing is there.
pub fn open(path: &Path) -> Result<Option<File>, Refused> {
    Ok(open_with_len(path)?.map(|(file, _)| file))
}

fn open_with_len(path: &Path) -> Result<Option<(File, u64)>, Refused> {
    let file = match open_no_follow(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) if is_link_error(&e) => return Err(Refused::NotRegular("a symbolic link")),
        Err(e) => return Err(Refused::Failed(e)),
    };
    let meta = file.metadata().map_err(Refused::Failed)?;
    if meta.is_symlink() {
        Err(Refused::NotRegular("a symbolic link"))
    } else if meta.is_file() {
        Ok(Some((file, meta.len())))
    } else if meta.is_dir() {
        Err(Refused::NotRegular("a folder"))
    } else {
        Err(Refused::NotRegular("a pipe, socket or device"))
    }
}

/// Opens whatever is at `path` for reading, without following a link at its last name and without
/// blocking on a pipe; the caller checks its type. `None` means nothing is there, and a link is
/// [`Refused::NotRegular`].
pub fn open_unfollowed(path: &Path) -> Result<Option<File>, Refused> {
    match open_no_follow(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if is_link_error(&e) => Err(Refused::NotRegular("a symbolic link")),
        Err(e) => Err(Refused::Failed(e)),
    }
}

/// The bytes of the regular file at `path`, at most `max` of them; a longer file is
/// [`Refused::TooLong`]. `None` means nothing is there.
pub fn read(path: &Path, max: usize) -> Result<Option<Vec<u8>>, Refused> {
    let Some((file, len)) = open_with_len(path)? else {
        return Ok(None);
    };
    if len > max as u64 {
        return Err(Refused::TooLong);
    }
    let cap = usize::try_from(len)
        .unwrap_or(max)
        .min(max)
        .saturating_add(1);
    read_from_sized(file, max, cap).map(Some)
}

/// At most `max` bytes from `file`; a longer file is [`Refused::TooLong`].
pub fn read_from(file: impl Read, max: usize) -> Result<Vec<u8>, Refused> {
    read_from_sized(file, max, 0)
}

fn read_from_sized(file: impl Read, max: usize, capacity: usize) -> Result<Vec<u8>, Refused> {
    let mut bytes = Vec::with_capacity(capacity);
    file.take((max as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(Refused::Failed)?;
    if bytes.len() > max {
        return Err(Refused::TooLong);
    }
    Ok(bytes)
}

/// Whether `path` is absent or a regular file, without following a link. Used before handing the
/// path to a library, such as SQLite, that opens it itself.
pub fn absent_or_regular(path: &Path) -> Result<bool, Refused> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if file::is_link(&m) => Err(Refused::NotRegular("a symbolic link")),
        Ok(m) if m.is_file() => Ok(true),
        Ok(m) if m.is_dir() => Err(Refused::NotRegular("a folder")),
        Ok(_) => Err(Refused::NotRegular("a pipe, socket or device")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Refused::Failed(e)),
    }
}

#[cfg(unix)]
fn open_no_follow(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(unix)]
fn is_link_error(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ELOOP)
}

#[cfg(windows)]
fn open_no_follow(path: &Path) -> io::Result<File> {
    file::open_windows(path, true, false)
}

#[cfg(windows)]
fn is_link_error(_: &io::Error) -> bool {
    false
}

/// Open an existing plain directory without following a link at its final component.
pub fn open_plain_dir(path: &Path) -> io::Result<File> {
    checked_directory(path, true)
}

/// A checkout directory may be managed by a storage filter. A private
/// store still requires a plain directory with no reparse point.
pub fn open_input_dir(path: &Path) -> io::Result<File> {
    checked_directory(path, false)
}

fn checked_directory(path: &Path, pinned: bool) -> io::Result<File> {
    let directory = open_dir(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir() || (pinned && file::is_link(&metadata)) {
        return Err(io::Error::other("expected a plain directory"));
    }
    Ok(directory)
}

#[cfg(unix)]
fn open_dir(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

#[cfg(windows)]
fn open_dir(path: &Path) -> io::Result<File> {
    file::open_windows(path, false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_at_the_limit_reads_and_one_byte_more_is_too_long() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        std::fs::write(&path, "abcd").expect("write");
        assert_eq!(read(&path, 4).expect("read"), Some(b"abcd".to_vec()));
        assert!(matches!(read(&path, 3), Err(Refused::TooLong)));
        assert!(read(&dir.path().join("none"), 4).expect("absent").is_none());
    }

    #[test]
    fn the_largest_limit_reads_everything() {
        let bytes = read_from(&b"whole"[..], usize::MAX).expect("no overflow");
        assert_eq!(bytes, b"whole");
    }

    #[cfg(unix)]
    #[test]
    fn links_folders_and_pipes_are_refused_without_blocking() {
        let dir = tempfile::tempdir().expect("temp");
        let real = dir.path().join("real");
        std::fs::write(&real, "x").expect("write");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("link");
        let fifo = dir.path().join("fifo");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        for path in [&link, &fifo, &dir.path().to_path_buf()] {
            assert!(
                matches!(open(path), Err(Refused::NotRegular(_))),
                "{}",
                path.display()
            );
            assert!(matches!(
                absent_or_regular(path),
                Err(Refused::NotRegular(_))
            ));
        }
        assert!(absent_or_regular(&real).expect("regular"));
    }
}
