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

    /// Opens the folder at `path` refusing a link anywhere on the way where the kernel can: on
    /// Linux at every name of the path, elsewhere at its last name only.
    pub fn open_unlinked(path: &Path) -> io::Result<Dir> {
        Ok(Dir {
            held: os::open_unlinked(path)?,
            path: path.to_path_buf(),
        })
    }

    /// A path that names the held folder at this moment, for a call that only takes a path. On
    /// Linux it goes through the held descriptor, so it names this folder even after a rename. On
    /// macOS it is the folder's path as the kernel gives it now. On Windows the held folder cannot
    /// be renamed, so the path it was opened at names it.
    pub fn here(&self) -> io::Result<PathBuf> {
        os::folder_path(self)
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

    /// A second hold on the same folder, for a call on another thread such as a bounded flush.
    pub fn try_clone(&self) -> io::Result<Dir> {
        Ok(Dir {
            held: self.held.try_clone()?,
            path: self.path.clone(),
        })
    }

    /// The held handle, which keeps the folder it was opened on.
    pub fn into_file(self) -> File {
        self.held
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

    /// Removes the folder `name`, which must be empty.
    pub fn remove_folder(&self, name: &str) -> io::Result<()> {
        os::remove_folder(self, checked(name)?)
    }

    /// The identity of the entry `name` itself, never what a link there points at.
    pub fn entry_id(&self, name: &str) -> io::Result<FileId> {
        os::entry_id(self, checked(name)?)
    }

    /// The folder `name` inside this one, opened without following a link at that name.
    pub fn open_in(&self, name: &str) -> io::Result<Dir> {
        let name = checked(name)?;
        Ok(Dir {
            held: os::open_in(self, name)?,
            path: self.path.join(name),
        })
    }

    /// The names in the folder, without `.` and `..`, in the order the file system lists them. A
    /// name that is not Unicode is left out: no name this program writes is one.
    pub fn names(&self) -> io::Result<Vec<String>> {
        os::names(self)
    }

    /// What the entry `name` itself is, never what a link there points at.
    pub fn entry(&self, name: &str) -> io::Result<Entry> {
        os::entry(self, checked(name)?)
    }

    /// Flushes the folder, so the names in it survive a power cut.
    pub fn sync(&self) -> io::Result<()> {
        os::sync(self)
    }
}

/// What an entry of a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// A plain file: not a folder, a link or anything else.
    pub plain_file: bool,
    /// When its bytes were last written, in whole seconds since the Unix epoch.
    pub modified_secs: i64,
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
