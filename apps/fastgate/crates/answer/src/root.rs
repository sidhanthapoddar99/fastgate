//! A pinned root: a directory held open, below which every label is answered.

mod access;
mod label;
mod mounts;
mod parents;
mod sys;

pub use mounts::FileSystem;

pub(crate) use label::check as check_label;
pub(crate) use parents::Parents;
pub(crate) use sys::{HANDLE, link_target, open as open_below};

use crate::{Kind, Refused, Stamp};
use fastgate_tree::forbidden;
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, StatxFlags, openat2, statx};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// A directory held open for the life of the value. Every question below it opens from this
/// handle, follows no link the label does not name and stays on its mount, so a rename or a mount
/// above the root changes no answer.
#[derive(Debug)]
pub struct Root {
    fd: OwnedFd,
    path: PathBuf,
    stamp: Stamp,
    file_system: FileSystem,
}

impl Root {
    /// Pins the directory at `path`, which must be canonical: absolute, plain names only, and no
    /// link. A `..` would pin a folder whose parent is not the one its path names, so a lookup
    /// that climbs out of the root would continue in the wrong place.
    pub fn pin(path: &Path) -> Result<Self, Refused> {
        if forbidden(path) {
            return Err(Refused::Forbidden);
        }
        let below_slash = path.as_os_str().as_bytes().strip_prefix(b"/");
        check_label(Path::new(OsStr::from_bytes(
            below_slash.ok_or(Refused::NotALabel)?,
        )))?;
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
        #[cfg(test)]
        crate::touched::record(path.as_os_str().as_bytes());
        let fd = openat2(CWD, path, flags, Mode::empty(), ResolveFlags::NO_SYMLINKS)
            .map_err(sys::refusal)?;
        let stamp = Stamp::of(&fd)?;
        let file_system = FileSystem::of(fd.as_fd());
        Ok(Self {
            fd,
            path: path.to_owned(),
            stamp,
            file_system,
        })
    }

    /// The path the root was pinned at.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The root directory's stamp when it was pinned. Its mount is every label's mount.
    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    pub fn file_system(&self) -> &FileSystem {
        &self.file_system
    }

    /// The stamp of `label`, with one `statx` and no link followed. A link is stamped itself.
    pub fn stat(&self, label: &Path) -> Result<Stamp, Refused> {
        Parents::new(self).stamp(label)
    }

    /// The stamp and raw target of the link at `label`. A link's target cannot change in place,
    /// so the stamp taken through the same handle names the target read.
    pub fn link(&self, label: &Path) -> Result<(Stamp, Vec<u8>), Refused> {
        let link = self.open(check_label(label)?, HANDLE)?;
        let stamp = Stamp::of_on(&link, self.mount())?;
        if stamp.kind() != Kind::Link {
            return Err(Refused::Kind(stamp.kind()));
        }
        Ok((stamp, link_target(&link)?))
    }

    /// Checks the opened object against the observed stamp and the Linux null device's numbers.
    /// A read answer for the null sink must repeat this check when it is rebuilt.
    pub fn is_null_device(&self, label: &Path, expected: Stamp) -> Result<bool, Refused> {
        if expected.kind() != Kind::CharDevice {
            return Ok(false);
        }
        let fd = self.open(check_label(label)?, HANDLE)?;
        if Stamp::of_on(&fd, self.mount())? != expected {
            return Err(Refused::Changed);
        }
        let stat = statx(&fd, "", AtFlags::EMPTY_PATH, StatxFlags::TYPE).map_err(Refused::Errno)?;
        Ok((stat.stx_rdev_major, stat.stx_rdev_minor) == (1, 3))
    }

    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub(crate) fn mount(&self) -> u64 {
        self.stamp.mount()
    }

    /// Opens a checked label with `flags`; the empty label opens the root itself.
    pub(crate) fn open(&self, label: &[u8], flags: OFlags) -> Result<OwnedFd, Refused> {
        let path: &[u8] = if label.is_empty() { b"." } else { label };
        open_below(self.fd(), path, flags)
    }
}
