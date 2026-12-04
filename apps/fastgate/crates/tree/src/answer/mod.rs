//! Answers: what each asked name is now, and the fold that hashes them into X.
//!
//! An answer holds both the portable fields every lane binds and the raw fields only the raw
//! projection binds: device and inode numbers, link counts, sizes, times, a listing's native order
//! and, through the fold, each root's absolute path. Which fields an answer must hold follows from
//! the label's ask bits and the object's kind; an answer that lacks one, or holds one its question
//! did not ask for, is refused, because hashing less than was asked would let a change go unseen.

mod fold;
mod listing;
mod own;

pub use fold::{Fold, Projection};
pub use listing::{Listing, RawEntry};

use crate::{AccessMode, Digest, Error, Result};

/// One label's answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Answer {
    /// The name does not exist: the lookup failed with ENOENT.
    Absent,
    /// The lookup failed with another error, such as EACCES or ENOTDIR.
    Denied(Errno),
    /// Boxed, because an object is far larger than the other answers.
    Present(Box<Object>),
    /// Stable lease-directory attributes common to both projections.
    LeaseAncestor(Box<LeaseAncestor>),
}

impl Answer {
    pub fn present(object: Object) -> Self {
        Self::Present(Box::new(object))
    }

    pub fn denied(errno: i32) -> Result<Self> {
        Ok(Self::Denied(Errno::new(errno)?))
    }
}

/// A Linux error number other than ENOENT, which is [`Answer::Absent`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Errno(u16);

impl Errno {
    const ENOENT: i32 = 2;

    pub fn new(errno: i32) -> Result<Self> {
        match u16::try_from(errno) {
            Ok(value @ 1..=4095) if errno != Self::ENOENT => Ok(Self(value)),
            _ => Err(Error::BadField("errno")),
        }
    }

    pub fn get(self) -> i32 {
        i32::from(self.0)
    }
}

/// Outcomes of the exact requested access masks. An unasked mask has no outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessAnswers([Option<u16>; 7]);

impl AccessAnswers {
    /// Combines observations of one object only if all repeated probes agree.
    pub fn merge(&mut self, next: &Self) -> Option<()> {
        for (held, next) in self.0.iter_mut().zip(next.0) {
            if let Some(next) = next {
                match held {
                    Some(held) if *held != next => return None,
                    Some(_) => {}
                    None => *held = Some(next),
                }
            }
        }
        Some(())
    }

    pub fn set(&mut self, mode: AccessMode, errno: Option<Errno>) {
        self.0[usize::from(mode.bits() - 1)] = Some(errno.map_or(0, |errno| errno.0));
    }

    pub fn result(&self, mode: AccessMode) -> Option<Option<Errno>> {
        self.0[usize::from(mode.bits() - 1)].map(|code| (code != 0).then_some(Errno(code)))
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = (AccessMode, u16)> + '_ {
        self.0.iter().enumerate().filter_map(|(i, code)| {
            let mode = AccessMode::from_bits((i + 1) as u8)?;
            Some((mode, (*code)?))
        })
    }
}

/// An object's kind, as `statx` or a directory listing gives it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Regular,
    Directory,
    Symlink,
    Fifo,
    Socket,
    CharDevice,
    BlockDevice,
}

impl Kind {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Regular => 1,
            Self::Directory => 2,
            Self::Symlink => 3,
            Self::Fifo => 4,
            Self::Socket => 5,
            Self::CharDevice => 6,
            Self::BlockDevice => 7,
        }
    }
}

/// The permission bits (at most `0o7777`), owner and group.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Meta {
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
}

/// The Linux identity and permissions of a directory whose own entries may change.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct StableDirectory {
    pub device: (u32, u32),
    pub inode: u64,
    pub meta: Meta,
}

/// The verified kernel filesystem of a traversed host directory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HostFilesystem {
    Proc,
    Sys,
}

/// The device and inode of an opened directory. The answer's kind is Directory.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DirectoryIdentity {
    pub device: (u32, u32),
    pub inode: u64,
}

/// A lease ancestor's directory identity and permissions. Entry churn changes none of these.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct LeaseAncestor {
    pub meta: Meta,
    pub device: (u32, u32),
    pub inode: u64,
    pub mount: u64,
}

/// The filesystem type and flags returned by a filesystem-kind question.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FileSystemKind {
    pub magic: u64,
    pub flags: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Time {
    pub sec: i64,
    pub nsec: u32,
}

/// The metadata only the raw projection binds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct RawMeta {
    pub dev: u64,
    pub rdev: u64,
    pub mount_id: u64,
    pub ino: u64,
    pub nlink: u64,
    pub size: u64,
    pub blocks: u64,
    pub atime: Time,
    pub btime: Time,
    pub ctime: Time,
    pub mtime: Time,
}

/// A present object. Build one with [`Object::new`] and fill the fields its question asks for:
///
/// - `meta` when the label was stat'd, read or executed;
/// - `content`, the SHA-256 of the bytes, when such a label is a regular file;
/// - `exec`, the exec bits (within `0o111`), when a regular file was executed. Its mode may hold
///   no set-id bit;
/// - `link`, the raw target, whenever the object is a symbolic link, whatever was asked of it;
/// - `listing` when a directory was listed;
/// - `filesystem_kind` when the filesystem type and mount flags were asked for;
/// - `character_device` for a permitted device's major and minor numbers;
/// - `controlling_terminal_device` when the device caused an open to fail without a terminal;
/// - `stable_directory` for a verified directory whose entries are outputs;
/// - `host_pseudo_parent` for a directory traversed on the way to a kernel setting;
/// - `raw` for the raw projection, which refuses a present object without it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Object {
    pub kind: Kind,
    pub anchor: Option<DirectoryIdentity>,
    pub meta: Option<Meta>,
    pub content: Option<Digest>,
    pub exec: Option<u16>,
    pub link: Option<Vec<u8>>,
    pub listing: Option<Listing>,
    pub filesystem_kind: Option<FileSystemKind>,
    pub character_device: Option<(u32, u32)>,
    pub controlling_terminal_device: bool,
    pub stable_directory: Option<StableDirectory>,
    pub host_pseudo_parent: Option<HostFilesystem>,
    pub raw: Option<RawMeta>,
    pub access: AccessAnswers,
}

impl Object {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            anchor: None,
            meta: None,
            content: None,
            exec: None,
            link: None,
            listing: None,
            filesystem_kind: None,
            character_device: None,
            controlling_terminal_device: false,
            stable_directory: None,
            host_pseudo_parent: None,
            raw: None,
            access: AccessAnswers::default(),
        }
    }
}
