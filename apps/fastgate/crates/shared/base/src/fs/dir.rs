//! A pinned folder: opened once without following a link, held open, and named by its identity.
//! Every entry call names a file inside it by one plain name, so a folder renamed or replaced after
//! it was opened can never redirect a write.
//!
//! On Unix the calls are relative to the held descriptor (`openat`, `renameat`, `unlinkat`). On
//! Windows the held handle denies delete sharing, so nobody can rename or remove the folder while
//! it is held, and each call names `folder\name`; a reparse point at a name is refused.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use super::file::FileId;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

/// A folder held open, with the path it was opened at.
#[derive(Debug)]
pub struct Dir {
    held: File,
    path: PathBuf,
}

impl Dir {
    /// Opens the folder at `path`. A link at its last name, or anything that is not a folder, is
    /// refused.
    pub fn open(path: &Path) -> io::Result<Dir> {
        Ok(Dir {
            held: os::open(path)?,
            path: path.to_path_buf(),
        })
    }

    /// The path the folder was opened at. It names this folder for as long as the folder is held
    /// on Windows; on Unix only the descriptor is sure.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The held handle.
    pub fn file(&self) -> &File {
        &self.held
    }

    /// The identity of the held folder.
    pub fn id(&self) -> io::Result<FileId> {
        super::file::id_from_file(&self.held)
    }

    /// Creates `name` for writing, private to the owner. It fails when the name is taken, even by
    /// a link.
    pub fn create_new(&self, name: &str) -> io::Result<File> {
        os::create_new(self, checked(name)?)
    }

    /// Renames `from` to `to`, both in this folder, failing with [`io::ErrorKind::AlreadyExists`]
    /// when `to` is taken.
    pub fn rename_new(&self, from: &str, to: &str) -> io::Result<()> {
        os::rename_new(self, checked(from)?, checked(to)?)
    }

    /// Removes the file `name`.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        os::remove(self, checked(name)?)
    }

    /// The identity of the entry `name` itself, never what a link there points at.
    pub fn entry_id(&self, name: &str) -> io::Result<FileId> {
        os::entry_id(self, checked(name)?)
    }

    /// Flushes the folder, so the names in it survive a power cut.
    pub fn sync(&self) -> io::Result<()> {
        os::sync(self)
    }
}

/// A name is one plain component: no separator, no `.` or `..`, not empty.
fn checked(name: &str) -> io::Result<&str> {
    let bad = name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || (cfg!(windows) && (name.contains('\\') || name.contains(':')));
    if bad {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("'{name}' is not one plain name"),
        ));
    }
    Ok(name)
}

#[cfg(all(test, unix))]
mod tests;
