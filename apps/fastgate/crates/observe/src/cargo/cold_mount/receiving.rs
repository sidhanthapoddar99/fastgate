//! Read-only check of the receiving checkout's cache namespace.

use super::{CargoTargetIdentity, PATH, below, directory, filesystem, invalid, parent};
use fastgate_tree::FileSystemKind;
use rustix::fd::AsFd;
use rustix::fs::{self, Access, AtFlags, OFlags, StatVfsMountFlags};
use rustix::io::Errno;
use std::{io, path::Path};

/// Two consecutive reads of this value can prove the local cache parent and its target
/// stayed in place. Only the filesystem kind is shared between checkouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoMountView {
    parent: CargoTargetIdentity,
    filesystem: FileSystemKind,
    target: Option<CargoTargetIdentity>,
}

impl CargoMountView {
    pub fn read(target: &Path) -> io::Result<Self> {
        let root = directory(parent(target)?)?;
        let name = target.file_name().ok_or_else(invalid)?;
        let parent = CargoTargetIdentity::of(&root)?;
        let filesystem = filesystem(&root)?;
        if !parent.protected() {
            return Err(invalid());
        }
        let target = match below(&root, Path::new(name), PATH | OFlags::DIRECTORY) {
            Ok(fd) => {
                let identity = CargoTargetIdentity::of(fd)?;
                if !identity.protected() {
                    return Err(invalid());
                }
                Some(identity)
            }
            Err(why) if why.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => {
                permits_creation(&root)?;
                None
            }
            Err(why) => return Err(why),
        };
        Ok(Self {
            parent,
            filesystem,
            target,
        })
    }

    pub fn is_vacant(&self) -> bool {
        self.target.is_none()
    }
}

fn permits_creation(root: impl AsFd) -> io::Result<()> {
    let access = Access::WRITE_OK | Access::EXEC_OK;
    fs::accessat(&root, ".", access, AtFlags::EACCESS)?;
    if fs::fstatvfs(&root)?
        .f_flag
        .contains(StatVfsMountFlags::RDONLY)
    {
        return Err(invalid());
    }
    let readable = below(root, Path::new("."), OFlags::RDONLY | OFlags::DIRECTORY)?;
    match fs::fgetxattr_query(readable, "system.posix_acl_default") {
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(()),
        Err(why) => Err(why.into()),
        Ok(_) => Err(invalid()),
    }
}
