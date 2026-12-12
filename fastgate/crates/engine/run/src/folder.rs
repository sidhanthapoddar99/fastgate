//! A target's own folder for one run: made by this run alone, private to its user, and every file in
//! it reached only through the folder fastgate made, never through a link.
//!
//! The folder starts empty. For each producer, use a distinct folder and expect its output at
//! names the caller did not write. Read only regular files with the folder's owner and one name.
//! Every write replaces the name with a new file, so nothing outside the folder is ever written
//! through a name in it.

mod producer;
use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::scratch::Scratch;
pub use producer::Producer;

use std::fs::File;
use std::path::Path;

/// A folder this run made.
#[derive(Debug, Clone)]
pub struct Folder(Claimed);

impl Folder {
    /// Makes the folder at `path`, which must not exist yet, readable by its user alone.
    pub fn claim(path: &Path) -> Result<Self, String> {
        Claimed::claim(path).map(Self)
    }

    /// Reopen a coordinator-owned directory by the identity recorded when it was claimed.
    pub fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Self, String> {
        Claimed::reopen_claim(path, identity).map(Self)
    }

    /// Opens an existing private run folder without creating it or following its final name.
    pub fn open_private(path: &Path) -> Result<Self, String> {
        Claimed::open_private(path).map(Self)
    }

    pub fn identity(&self) -> (u64, u64) {
        self.0.identity()
    }

    /// Claims a directory beneath this run's verified folder.
    pub fn claim_child(&self, name: &str) -> Result<Self, String> {
        self.0.claim_child(name).map(Self)
    }

    /// Opens a private log as a new file. An existing entry is always a fault.
    pub fn new_file(&self, name: &str) -> Result<File, String> {
        self.0.new_file(name)
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// The bytes of a regular file in this exact folder, or `None` when the name is absent.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.0.read(name)
    }

    /// Like `read`, refusing a record larger than the limit.
    pub fn read_bounded(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        self.0.read_bounded(name, max)
    }

    /// Puts `bytes` at `name` in a new file renamed over the name, so the name is replaced, never
    /// written through.
    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.replace(name, bytes)
    }

    /// Publishes a new file, accepting a concurrent writer's identical contents.
    pub fn write_once(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.write_once(name, bytes)
    }

    /// Removes `name` from the folder, when it is there; a link is removed itself.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        self.0.remove(name)
    }
}

#[cfg(test)]
mod tests;
