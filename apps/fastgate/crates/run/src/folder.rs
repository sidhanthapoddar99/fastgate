//! A target's own folder for one run: made by this run alone, private to its user, and every file in
//! it reached only through the folder fastgate made, never through a link.
//!
//! The folder starts empty. For each producer, use a distinct folder and expect its output at
//! names the caller did not write. Read only regular files with the folder's owner and one name.
//! Every write replaces the name with a new file, so nothing outside the folder is ever written
//! through a name in it.

mod producer;
mod rust_producer;
pub use fastgate_process::scratch::{Scratch, ScratchIdentity};
pub use producer::Producer;
pub use rust_producer::{RustProducerDirectory, RustProducerLease};

use nix::fcntl::{OFlag, openat, renameat};
use nix::sys::stat::{FileStat, Mode, fstat, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

/// A folder this run made.
#[derive(Debug, Clone)]
pub struct Folder {
    path: PathBuf,
    dev: u64,
    ino: u64,
    uid: u32,
}

impl Folder {
    const DIRECTORY: OFlag = OFlag::O_RDONLY
        .union(OFlag::O_DIRECTORY)
        .union(OFlag::O_NOFOLLOW)
        .union(OFlag::O_CLOEXEC);

    /// Makes the folder at `path`, which must not exist yet, readable by its user alone.
    pub fn claim(path: &Path) -> Result<Self, String> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(path)
            .map_err(|e| format!("{} could not be made this run's own: {e}", path.display()))?;
        let fd = Self::open_path(path)?;
        Self::claimed(path.to_owned(), &fd)
    }

    /// Reopen a coordinator-owned directory by the identity recorded when it was claimed.
    pub fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Self, String> {
        let fd = Self::open_path(path)?;
        let st = stat_of(&fd, path)?;
        if (st.st_dev, st.st_ino) != identity
            || st.st_uid != rustix::process::geteuid().as_raw()
            || st.st_mode & 0o077 != 0
        {
            return Err(format!(
                "{} is no longer this invocation's private folder",
                path.display()
            ));
        }
        Self::claimed(path.to_owned(), &fd)
    }

    /// Opens an existing private run folder without creating it or following its final name.
    pub fn open_private(path: &Path) -> Result<Self, String> {
        let fd = Self::open_path(path)?;
        let st = stat_of(&fd, path)?;
        if st.st_uid != rustix::process::geteuid().as_raw() || st.st_mode & 0o077 != 0 {
            return Err(format!("{} is not a private run folder", path.display()));
        }
        Self::claimed(path.to_owned(), &fd)
    }

    pub fn identity(&self) -> (u64, u64) {
        (self.dev, self.ino)
    }

    fn claimed(path: PathBuf, fd: &OwnedFd) -> Result<Self, String> {
        let st = stat_of(fd, &path)?;
        Ok(Self {
            path,
            dev: st.st_dev,
            ino: st.st_ino,
            uid: st.st_uid,
        })
    }

    /// Claims a directory beneath this run's verified folder.
    pub fn claim_child(&self, name: &str) -> Result<Self, String> {
        file_name(name)?;
        let dir = self.open()?;
        let path = self.path.join(name);
        let failed = |e| format!("{} could not be made this run's own: {e}", path.display());
        mkdirat(&dir, name, Mode::S_IRWXU).map_err(failed)?;
        let fd = openat(&dir, name, Self::DIRECTORY, Mode::empty()).map_err(failed)?;
        Self::claimed(path, &fd)
    }

    /// Opens a private log as a new file. An existing entry is always a fault.
    pub(crate) fn new_file(&self, name: &str) -> Result<File, String> {
        file_name(name)?;
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        openat(&self.open()?, name, flags, Mode::S_IRUSR | Mode::S_IWUSR)
            .map(File::from)
            .map_err(|e| {
                format!(
                    "the log {} could not be created: {e}",
                    self.path.join(name).display()
                )
            })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The bytes of a regular file in this exact folder, or `None` when the name is absent.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.read_bounded(name, usize::MAX)
    }

    /// Like `read`, refusing a record larger than the limit.
    pub fn read_bounded(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        file_name(name)?;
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
        self.own(&st, &shown)?;
        let mut bytes = Vec::new();
        std::fs::File::from(fd)
            .take((max as u64).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{}: {e}", shown.display()))?;
        if bytes.len() > max {
            return Err(format!("{} exceeded the record limit", shown.display()));
        }
        Ok(Some(bytes))
    }

    /// Puts `bytes` at `name` in a new file renamed over the name, so the name is replaced, never
    /// written through.
    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.replace_mode(name, bytes, 0o600)
    }

    /// Writes an input script that a producer will execute.
    pub(crate) fn replace_executable(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.replace_mode(name, bytes, 0o700)
    }

    fn replace_mode(&self, name: &str, bytes: &[u8], mode: u32) -> Result<(), String> {
        let dir = self.open()?;
        let shown = self.path.join(name);
        let fresh = format!(".{name}.fastgate-new");
        let _ = unlinkat(&dir, fresh.as_str(), UnlinkatFlags::NoRemoveDir);
        let flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let fd = openat(&dir, fresh.as_str(), flags, Mode::from_bits_truncate(mode))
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
        let fd = Self::open_path(&self.path)?;
        let st = stat_of(&fd, &self.path)?;
        if (st.st_dev, st.st_ino) != (self.dev, self.ino) {
            return Err(format!(
                "{} is no longer the folder this run made",
                self.path.display()
            ));
        }
        Ok(fd)
    }

    fn open_path(path: &Path) -> Result<OwnedFd, String> {
        nix::fcntl::open(path, Self::DIRECTORY, Mode::empty())
            .map_err(|e| format!("{} could not be opened: {e}", path.display()))
    }

    /// Whether the file `st` is one a child of this run wrote: a regular file of the folder's owner
    /// with one name.
    fn own(&self, st: &FileStat, shown: &Path) -> Result<(), String> {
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
        Ok(())
    }
}

fn file_name(name: &str) -> Result<(), String> {
    if Path::new(name).file_name() != Some(OsStr::new(name)) {
        return Err("a run artifact needs a single file name".to_owned());
    }
    Ok(())
}

fn stat_of(fd: &OwnedFd, shown: &Path) -> Result<FileStat, String> {
    fstat(fd).map_err(|e| format!("{} could not be looked at: {e}", shown.display()))
}

#[cfg(test)]
mod tests;
