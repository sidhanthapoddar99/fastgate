//! The kind of a file-system object.

use rustix::fs::{FileType, RawMode};

/// The kind of a file-system object, from its mode or its directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    File,
    Directory,
    Link,
    Fifo,
    Socket,
    CharDevice,
    BlockDevice,
}

impl Kind {
    /// The kind a mode's type bits name, or `None` for bits that name no kind.
    pub(crate) fn from_mode(mode: RawMode) -> Option<Self> {
        Self::from_file_type(FileType::from_raw_mode(mode))
    }

    /// The kind a file type names, or `None` when the file system did not say.
    pub(crate) fn from_file_type(kind: FileType) -> Option<Self> {
        Some(match kind {
            FileType::RegularFile => Self::File,
            FileType::Directory => Self::Directory,
            FileType::Symlink => Self::Link,
            FileType::Fifo => Self::Fifo,
            FileType::Socket => Self::Socket,
            FileType::CharacterDevice => Self::CharDevice,
            FileType::BlockDevice => Self::BlockDevice,
            FileType::Unknown => return None,
        })
    }
}
