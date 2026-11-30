//! A provider's read-only mount, rechecked through the name seen by the payload.

use crate::{Presence, forbidden};
use rustix::fs::{self, AtFlags, CWD, Mode, OFlags, ResolveFlags, StatVfsMountFlags, StatxFlags};
use std::{
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

const PIN: OFlags = OFlags::PATH.union(OFlags::CLOEXEC);
const UNIQUE_MOUNT: StatxFlags = StatxFlags::from_bits_retain(nix::libc::STATX_MNT_ID_UNIQUE);
const INSIDE: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RootIdentity {
    pub device: u64,
    pub inode: u64,
    pub mount: u64,
}

#[derive(Clone, Debug)]
pub struct ReadOnlyRoot {
    path: PathBuf,
    fd: Arc<OwnedFd>,
    identity: RootIdentity,
}

impl AsFd for ReadOnlyRoot {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl ReadOnlyRoot {
    /// The provider must hold the source generation against writes through any other name.
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute()
            || forbidden(path)
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = open_root(path)?;
        let identity = identify(&fd)?;
        Ok(Self {
            path: path.to_owned(),
            fd: Arc::new(fd),
            identity,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn identity(&self) -> RootIdentity {
        self.identity
    }

    pub fn recheck(&self) -> io::Result<()> {
        if identify(&open_root(&self.path)?)? != self.identity
            || identify(&self.fd)? != self.identity
        {
            return Err(io::Error::other("the protected root changed"));
        }
        Ok(())
    }

    pub fn executable(&self, relative: &Path) -> io::Result<File> {
        if forbidden(relative)
            || relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let fd = fs::openat2(&*self.fd, relative, PIN, Mode::empty(), INSIDE)?;
        let stat = fs::fstat(&fd)?;
        if fs::FileType::from_raw_mode(stat.st_mode) != fs::FileType::RegularFile
            || stat.st_mode & 0o111 == 0
        {
            return Err(io::Error::other(
                "the retained artifact is not an executable file",
            ));
        }
        let proc_file = format!("/proc/self/fd/{}", fd.as_raw_fd());
        Ok(File::from(fs::open(
            proc_file.as_str(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME,
            Mode::empty(),
        )?))
    }

    pub(crate) fn binds(&self, root: &Path, path: &Path, presence: Presence) -> bool {
        if forbidden(path) || path.components().any(|c| c == Component::ParentDir) {
            return false;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            return false;
        };
        let suffix = if relative.as_os_str().is_empty() {
            Path::new(".")
        } else {
            relative
        };
        let opened = fs::openat2(&*self.fd, suffix, PIN, Mode::empty(), INSIDE);
        matches!(
            (presence, opened),
            (Presence::Present, Ok(_)) | (Presence::Missing, Err(rustix::io::Errno::NOENT))
        )
    }
}

fn open_root(path: &Path) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        CWD,
        path,
        PIN | OFlags::DIRECTORY,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?)
}

fn identify(fd: &OwnedFd) -> io::Result<RootIdentity> {
    let flags = fs::fstatvfs(fd)?.f_flag;
    let stat = fs::fstat(fd)?;
    let mount = fs::statx(fd, "", AtFlags::EMPTY_PATH, UNIQUE_MOUNT)?;
    if !flags.contains(StatVfsMountFlags::RDONLY)
        || !StatxFlags::from_bits_retain(mount.stx_mask).contains(UNIQUE_MOUNT)
    {
        return Err(io::Error::other(
            "the source view has no read-only mount identity",
        ));
    }
    Ok(RootIdentity {
        device: stat.st_dev,
        inode: stat.st_ino,
        mount: mount.stx_mnt_id,
    })
}
