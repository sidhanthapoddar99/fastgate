//! A folder this process made for itself: private to its user, and every file in it reached only
//! through the folder that was made, never through a link.
//!
//! On Unix each call opens the folder again without following a link, checks it is the one that
//! was made, and names the file relative to the opened folder. On Windows each call checks the
//! folder's identity the same way and refuses a reparse point at the name. Every write replaces
//! the name with a new file, so nothing outside the folder is ever written through a name in it.

#[cfg(unix)]
#[path = "claimed/unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "claimed/windows.rs"]
mod sys;

use super::file::FileId;
use std::fs::File;
use std::path::{Path, PathBuf};

/// A folder this process made.
#[derive(Debug, Clone)]
pub struct Claimed {
    path: PathBuf,
    id: FileId,
    /// The folder's owner, which every file read from it must share.
    #[cfg(unix)]
    uid: u32,
}

impl Claimed {
    /// Makes the folder at `path`, which must not exist yet, readable by its user alone.
    pub fn claim(path: &Path) -> Result<Self, String> {
        sys::claim(path)
    }

    /// Reopens a folder by the identity recorded when it was claimed.
    pub fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Self, String> {
        sys::reopen_claim(path, identity)
    }

    /// Opens an existing private folder without creating it or following its final name.
    pub fn open_private(path: &Path) -> Result<Self, String> {
        sys::open_private(path)
    }

    /// The device and inode, or volume and file index, the folder had when it was claimed.
    pub fn identity(&self) -> (u64, u64) {
        (self.id.device, self.id.inode)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Claims a folder beneath this one.
    pub fn claim_child(&self, name: &str) -> Result<Self, String> {
        sys::claim_child(self, name)
    }

    /// Opens a private log as a new file. An existing entry is always a fault.
    pub fn new_file(&self, name: &str) -> Result<File, String> {
        sys::new_file(self, name)
    }

    /// The bytes of a regular file in this exact folder, or `None` when the name is absent.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.read_bounded(name, usize::MAX)
    }

    /// Like `read`, refusing a record larger than the limit.
    pub fn read_bounded(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        sys::read_bounded(self, name, max)
    }

    /// Puts `bytes` at `name` in a new file renamed over the name, so the name is replaced, never
    /// written through.
    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        sys::replace(self, name, bytes)
    }

    /// Removes `name` from the folder, when it is there; a link is removed itself.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        sys::remove(self, name)
    }
}

#[cfg(test)]
mod tests;
