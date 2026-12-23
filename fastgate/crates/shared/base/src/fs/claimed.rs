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
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A folder this process made, which starts empty. For each producer of files, use a distinct folder
/// and expect its output at names the caller did not write. Read only regular files with the
/// folder's owner and one name.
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
    /// written through. There is no wait for the disk: what a run leaves in its own folder is read on
    /// this boot, and a later reader takes a torn file as none.
    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        sys::replace(self, name, bytes)
    }

    /// Publishes complete bytes once. A concurrent writer's identical file also succeeds.
    pub fn write_once(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if self.matches(name, bytes)? {
            return Ok(());
        }
        let dir = super::dir::Dir::open(self.path()).map_err(|why| why.to_string())?;
        let id = dir.id().map_err(|why| why.to_string())?;
        if (id.device, id.inode) != self.identity() {
            return Err(format!(
                "{} is no longer the claimed folder",
                self.path.display()
            ));
        }
        match publish(&dir, name, bytes) {
            Ok(()) => Ok(()),
            Err(_) if self.matches(name, bytes)? => Ok(()),
            Err(why) => Err(format!(
                "{} could not be published: {why}",
                self.path.join(name).display()
            )),
        }
    }

    fn matches(&self, name: &str, bytes: &[u8]) -> Result<bool, String> {
        match self.read_bounded(name, bytes.len())? {
            Some(existing) if existing == bytes => Ok(true),
            None => Ok(false),
            Some(_) => Err(format!(
                "{} has different contents",
                self.path.join(name).display()
            )),
        }
    }

    /// Removes `name` from the folder, when it is there; a link is removed itself.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        sys::remove(self, name)
    }
}

/// A folder for one short use, which goes with this value when nothing is left in it. A run makes one
/// for each of its cases, and thousands of empty folders make every later look at the logs slow.
#[derive(Debug)]
pub struct Passing(Claimed);

impl Passing {
    pub fn new(folder: Claimed) -> Self {
        Self(folder)
    }
}

impl std::ops::Deref for Passing {
    type Target = Claimed;

    fn deref(&self) -> &Claimed {
        &self.0
    }
}

impl Drop for Passing {
    fn drop(&mut self) {
        // The system refuses this for a folder that holds anything.
        let _ = std::fs::remove_dir(self.path());
    }
}

fn publish(dir: &super::dir::Dir, name: &str, bytes: &[u8]) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        let temp = format!(
            "{}{}",
            super::atomic::temp_prefix(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        match dir.create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(why) if why.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(why) => return Err(why),
        }
    };
    let written = file.write_all(bytes);
    drop(file);
    let result = written.and_then(|()| dir.rename_new(&temp, name));
    if result.is_err() {
        let _ = dir.remove(&temp);
    }
    result
}

#[cfg(test)]
mod tests;
