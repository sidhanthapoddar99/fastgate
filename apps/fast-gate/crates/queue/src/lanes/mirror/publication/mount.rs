use super::filesystem::ReadOnlySource;
use crate::lanes::fs::{OwnedRoot, RootIdentity};
use crate::model::RunId;
mod helper;

use fuser::{BackgroundSession, Config, Session, SessionACL};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(super) struct Mount {
    root: Option<OwnedFd>,
    session: Option<BackgroundSession>,
    connection: OwnedFd,
    location: Mountpoint,
    identity: RootIdentity,
}

impl Mount {
    pub fn publish(source: ReadOnlySource, parent: &Path) -> io::Result<Self> {
        let location = Mountpoint::create(parent)?;
        location.base.verify_name()?;
        let device = helper::mount(&location.path)?;
        let connection = rustix::io::fcntl_dupfd_cloexec(&device, 0)?;
        let session =
            Session::from_fd(source, device, SessionACL::Owner, Config::default())?.spawn()?;
        let root = location.open_bound()?;
        let identity = read_only_identity(&root)?;
        if identity.mount == location.base.identity.mount {
            return Err(Errno::STALE.into());
        }
        Ok(Self {
            root: Some(root),
            session: Some(session),
            connection,
            location,
            identity,
        })
    }

    pub fn identity(&self) -> RootIdentity {
        self.identity
    }

    pub fn path(&self) -> &Path {
        &self.location.path
    }

    pub fn verify_name_before(&self, until: Instant) -> io::Result<()> {
        let root = rustix::io::fcntl_dupfd_cloexec(self.root.as_ref().ok_or(Errno::STALE)?, 0)?;
        let parent = rustix::io::fcntl_dupfd_cloexec(&self.location.base.parent, 0)?;
        let name = self.location.base.name.clone();
        let path = self.location.path.clone();
        let identity = self.identity;
        fast_gate_observe::probe::within(until, move || {
            let _mount_pin = root;
            if read_only_identity(open_bound(&parent, &name, &path)?)? == identity {
                Ok(())
            } else {
                Err(Errno::STALE.into())
            }
        })?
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
    base: OwnedRoot,
}

impl Mountpoint {
    fn create(parent: &Path) -> io::Result<Self> {
        if !parent.is_absolute() {
            return Err(Errno::INVAL.into());
        }
        let parent_fd = open_mount(parent)?;
        let name = format!(".source-{}", RunId::generate());
        let base = OwnedRoot::create(parent_fd, OsStr::new(&name))?;
        Ok(Self {
            path: parent.join(name),
            base,
        })
    }

    fn open_bound(&self) -> io::Result<OwnedFd> {
        open_bound(&self.base.parent, &self.base.name, &self.path)
    }
}

fn open_bound(parent: impl AsFd, name: &OsStr, path: &Path) -> io::Result<OwnedFd> {
    let relative = fs::openat2(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    if RootIdentity::read(open_mount(path)?)? != RootIdentity::read(&relative)? {
        return Err(Errno::STALE.into());
    }
    Ok(relative)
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
