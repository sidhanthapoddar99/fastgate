//! What one checkout writes down for itself beside the passes, such as the last good end of a
//! recipe's block. A lost record costs work and never an answer.

use super::{Results, read, write_ordinary};
use serde::de::DeserializeOwned;
use std::io;
use std::path::{Path, PathBuf};

/// The records of the checkout at `root`.
#[derive(Debug, Clone)]
pub struct Records {
    folder: PathBuf,
    root: PathBuf,
    writable: bool,
}

impl Results {
    /// The records of the checkout at `root`. Nothing is written where these results are only read.
    pub fn records(&self, root: &Path) -> Records {
        Records {
            folder: self.folder.clone(),
            root: root.to_owned(),
            writable: self.writable,
        }
    }
}

impl Records {
    pub fn get<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        read(&self.path(name)).hint()
    }

    /// A one-use note. If it cannot be consumed, leave the decision to
    /// the ordinary lookup without it.
    pub fn take<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        if !self.writable {
            return None;
        }
        let path = self.path(name);
        let note = read(&path).hint()?;
        std::fs::remove_file(path).ok()?;
        Some(note)
    }

    pub fn keep<T: serde::Serialize>(&self, name: &str, record: &T) -> io::Result<()> {
        if !self.writable {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        write_ordinary(&self.path(name), &serde_json::to_vec(record)?)
    }

    fn path(&self, name: &str) -> PathBuf {
        super::memo_path(&self.folder, &self.root, name)
    }
}
