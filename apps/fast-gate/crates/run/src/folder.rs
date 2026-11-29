//! A target's own folder for one run: made by this run alone, private to its user, and every file in
//! it reached only through the folder fast-gate made, never through a link.
//!
//! The folder starts empty. For each producer, use a distinct folder and expect its output at
//! names the caller did not write. Read only regular files with the folder's owner and one name.
//! Every write replaces the name with a new file, so nothing outside the folder is ever written
//! through a name in it.

mod producer;
pub use fast_gate_process::scratch::Scratch;
pub use producer::Producer;

use nix::fcntl::{OFlag, openat, renameat};
use nix::sys::stat::{FileStat, Mode, fstat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

/// A folder this run made.
#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    dev: u64,
    ino: u64,
    uid: u32,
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
        };
        let st = stat_of(&f.open_raw()?, path)?;
        (f.dev, f.ino, f.uid) = (st.st_dev, st.st_ino, st.st_uid);
        Ok(f)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The bytes of a regular file in this exact folder, or `None` when the name is absent.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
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
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{}: {e}", shown.display()))?;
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
        let fresh = format!(".{name}.fast-gate-new");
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

fn stat_of(fd: &OwnedFd, shown: &Path) -> Result<FileStat, String> {
    fstat(fd).map_err(|e| format!("{} could not be looked at: {e}", shown.display()))
}

#[cfg(test)]
mod tests;
