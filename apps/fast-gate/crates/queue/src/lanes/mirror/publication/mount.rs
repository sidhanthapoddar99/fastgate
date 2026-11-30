use super::filesystem::ReadOnlySource;
use super::projection;
use crate::lanes::fs::{OwnedRoot, RootIdentity};
mod helper;

use fuser::BackgroundSession;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags};
use rustix::io::Errno;
use std::io;
use std::path::{Path, PathBuf};

mod startup;
pub use startup::{MountIntent, PublicationStartupError};

pub(super) struct Mount {
    root: Option<OwnedFd>,
    session: Option<BackgroundSession>,
    connection: OwnedFd,
    location: Mountpoint,
    identity: RootIdentity,
}

impl Mount {
    pub fn publish(source: ReadOnlySource, intent: &MountIntent) -> io::Result<Self> {
        startup::publish(source, intent, |_| Ok(()))
    }

    pub fn identity(&self) -> RootIdentity {
        self.identity
    }

    pub fn path(&self) -> &Path {
        &self.location.path
    }

    pub fn verify_name(&self) -> io::Result<()> {
        if self.root.is_none() {
            return Err(Errno::STALE.into());
        }
        self.verify_mount()?;
        Ok(())
    }

    fn verify_mount(&self) -> io::Result<()> {
        let current = self.location.open_bound()?;
        if read_only_identity(current)? != self.identity {
            return Err(Errno::STALE.into());
        }
        Ok(())
    }

    pub fn retire(&mut self) -> io::Result<()> {
        if self.root.is_some() {
            self.disconnect()?;
        }
        if self.session.is_some() {
            if !helper::connection_ended(&self.connection)? {
                return Err(Errno::BUSY.into());
            }
            self.session.take().ok_or(Errno::STALE)?.join()?;
        }
        self.location.base.remove_empty()?;
        Ok(())
    }

    fn disconnect(&mut self) -> io::Result<()> {
        self.verify_mount()?;
        self.root = None;
        if let Err(error) = helper::unmount(self.path()) {
            self.root = self.location.open_bound().ok();
            return Err(error);
        }
        Ok(())
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        if self.root.is_some() {
            let _ = self.disconnect();
        }
    }
}

struct Mountpoint {
    path: PathBuf,
    label: String,
    base: OwnedRoot,
}

impl Mountpoint {
    fn create(intent: &MountIntent) -> io::Result<Self> {
        let (parent, name) = (intent.path().parent(), intent.path().file_name());
        let (parent, name) = parent.zip(name).ok_or(Errno::INVAL)?;
        let parent_fd = open_mount(parent)?;
        if RootIdentity::read(&parent_fd)? != intent.parent_identity() {
            return Err(Errno::STALE.into());
        }
        let base = OwnedRoot::create(parent_fd, name)?;
        Ok(Self {
            path: intent.path().to_owned(),
            label: intent.label().to_owned(),
            base,
        })
    }

    fn observe(&self) -> io::Result<Option<u64>> {
        projection::publication_mount(&self.path, self.base.identity.mount, &self.label)
    }

    fn open_bound(&self) -> io::Result<OwnedFd> {
        let relative = fs::openat2(
            &self.base.parent,
            &self.base.name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        if RootIdentity::read(open_mount(&self.path)?)? != RootIdentity::read(&relative)? {
            return Err(Errno::STALE.into());
        }
        Ok(relative)
    }
}

impl Drop for Mountpoint {
    fn drop(&mut self) {
        // Never walk the path. An unresolved mount, swapped base or foreign child keeps it.
        let _ = self.base.remove_empty();
    }
}

fn open_mount(path: &Path) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?)
}

pub(super) fn read_only_identity(fd: impl AsFd) -> io::Result<RootIdentity> {
    const FUSE_MAGIC: i64 = 0x6573_5546;
    let mode = fs::fstat(&fd)?.st_mode;
    let flags = fs::fstatvfs(&fd)?.f_flag;
    let required = StatVfsMountFlags::RDONLY | StatVfsMountFlags::NODEV | StatVfsMountFlags::NOSUID;
    if FileType::from_raw_mode(mode) != FileType::Directory
        || fs::fstatfs(&fd)?.f_type != FUSE_MAGIC
        || !flags.contains(required)
    {
        return Err(Errno::STALE.into());
    }
    Ok(RootIdentity::read(fd)?)
}
