//! A target's own folder for one run: made by this run alone, private to its user, and every file in
//! it reached only through the folder fast-gate made, never through a link.
//!
//! A report, a list or a version a child wrote is evidence, so it is read only when it is a regular
//! file of the folder's owner with one name, written after the child started: a link, a hard link
//! to a file from elsewhere, or a file older than the child is refused, never read as this run's.
//! Every write replaces the name with a new file, so nothing outside the folder is ever written
//! through a name in it.

mod producer;
mod scratch;
pub use producer::Producer;
pub use scratch::Scratch;
pub(crate) use scratch::record as record_scratch;

use nix::fcntl::{OFlag, openat, renameat};
use nix::sys::stat::{FileStat, Mode, fstat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A folder this run made.
#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    dev: u64,
    ino: u64,
    uid: u32,
    created: SystemTime,
}

impl Folder {
    /// Makes the folder at `path`, which must not exist yet, readable by its user alone.
    pub fn claim(path: &Path) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| format!("{} could not be made this run's own: {e}", path.display()))?;
        let mut f = Self {
            path: path.to_owned(),
            dev: 0,
            ino: 0,
            uid: 0,
            created: UNIX_EPOCH,
        };
        let st = stat_of(&f.open_raw()?, path)?;
        (f.dev, f.ino, f.uid) = (st.st_dev, st.st_ino, st.st_uid);
        f.created =
            stamp(&st).ok_or_else(|| format!("{} has no readable timestamp", path.display()))?;
        Ok(f)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Captures launch time on the same timestamp clock as the producer's output files.
    pub fn checkpoint(&self) -> Result<SystemTime, String> {
        let name = ".started";
        let dir = self.open()?;
        let path = self.path.join(name);
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let fd = openat(&dir, name, flags, Mode::from_bits_truncate(0o600))
            .map_err(|e| format!("{} could not record producer start: {e}", path.display()))?;
        stamp(&stat_of(&fd, &path)?)
            .ok_or_else(|| format!("{} has no readable timestamp", path.display()))
    }

    /// The bytes of `name` in the folder, `None` when there is none. With `since`, the file must
    /// have been written by a child started then: one name, the folder's owner, stamped after it.
    pub fn read(&self, name: &str, since: Option<SystemTime>) -> Result<Option<Vec<u8>>, String> {
        let dir = self.open()?;
        let shown = self.path.join(name);
        let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let fd = match openat(&dir, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(nix::errno::Errno::ENOENT) => return Ok(None),
            Err(nix::errno::Errno::ELOOP) => {
                return Err(format!(
                    "{} is a link, not a file a child wrote",
                    shown.display()
                ));
            }
            Err(e) => return Err(format!("{}: {e}", shown.display())),
        };
        let st = stat_of(&fd, &shown)?;
        self.own(&st, &shown, since)?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{}: {e}", shown.display()))?;
        Ok(Some(bytes))
    }

    /// Puts `bytes` at `name` in a new file renamed over the name, so the name is replaced, never
    /// written through.
    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let dir = self.open()?;
        let shown = self.path.join(name);
        let fresh = format!(".{name}.fast-gate-new");
        let _ = unlinkat(&dir, fresh.as_str(), UnlinkatFlags::NoRemoveDir);
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let fd = openat(&dir, fresh.as_str(), flags, Mode::from_bits_truncate(0o600))
            .map_err(|e| format!("{} could not be written: {e}", shown.display()))?;
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("{} could not be written: {e}", shown.display()))?;
        renameat(&dir, fresh.as_str(), &dir, name)
            .map_err(|e| format!("{} could not be written: {e}", shown.display()))
    }

    /// Removes `name` from the folder, when it is there; a link is removed itself.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        match unlinkat(&self.open()?, name, UnlinkatFlags::NoRemoveDir) {
            Ok(()) | Err(nix::errno::Errno::ENOENT) => Ok(()),
            Err(e) => Err(format!(
                "{} could not be removed: {e}",
                self.path.join(name).display()
            )),
        }
    }

    /// The folder, opened without following a link, and checked to be the one this run made.
    fn open(&self) -> Result<OwnedFd, String> {
        let fd = self.open_raw()?;
        let st = stat_of(&fd, &self.path)?;
        if (st.st_dev, st.st_ino) != (self.dev, self.ino) {
            return Err(format!(
                "{} is no longer the folder this run made",
                self.path.display()
            ));
        }
        Ok(fd)
    }

    fn open_raw(&self) -> Result<OwnedFd, String> {
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        nix::fcntl::open(&self.path, flags, Mode::empty())
            .map_err(|e| format!("{} could not be opened: {e}", self.path.display()))
    }

    /// Whether the file `st` is one a child of this run wrote: a regular file of the folder's owner
    /// with one name, and with `since`, stamped no earlier than then.
    fn own(&self, st: &FileStat, shown: &Path, since: Option<SystemTime>) -> Result<(), String> {
        let refuse = |why: &str| Err(format!("{} {why}", shown.display()));
        if st.st_mode & libc::S_IFMT != libc::S_IFREG {
            return refuse("is not a regular file");
        }
        if st.st_uid != self.uid {
            return refuse("belongs to another user than its folder");
        }
        if st.st_nlink != 1 {
            return refuse("has another name too, so it may be a file from elsewhere");
        }
        if let Some(since) = since {
            if stamp(st).is_none_or(|t| t < self.created.max(since)) {
                return refuse("was written before the child that should have written it started");
            }
        }
        Ok(())
    }
}

fn stat_of(fd: &OwnedFd, shown: &Path) -> Result<FileStat, String> {
    fstat(fd).map_err(|e| format!("{} could not be looked at: {e}", shown.display()))
}

/// When the file was last written, or `None` for a stamp before 1970 or out of range.
fn stamp(st: &FileStat) -> Option<SystemTime> {
    let secs = u64::try_from(st.st_mtime).ok()?;
    let nanos = u32::try_from(st.st_mtime_nsec).ok()?;
    UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

#[cfg(test)]
mod tests;
