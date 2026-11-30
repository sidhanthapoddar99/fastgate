use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags, ResolveFlags, StatxFlags};
use rustix::io::{Errno, Result};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) const WITHIN: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

pub(super) fn directory(parent: impl AsFd, path: &Path) -> Result<OwnedFd> {
    fs::openat2(
        parent,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        WITHIN,
    )
}

pub(super) fn entry(parent: impl AsFd, name: &OsStr) -> Result<OwnedFd> {
    fs::openat2(
        parent,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        WITHIN,
    )
}

pub(super) fn mtime(stat: &fs::Stat) -> Result<SystemTime> {
    let seconds = u64::try_from(stat.st_mtime).map_err(|_| Errno::INVAL)?;
    let nanos = u32::try_from(stat.st_mtime_nsec).map_err(|_| Errno::INVAL)?;
    UNIX_EPOCH
        .checked_add(Duration::new(seconds, nanos))
        .ok_or(Errno::OVERFLOW)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RootIdentity {
    pub device: u64,
    pub inode: u64,
    pub mount: u64,
    #[serde(default)]
    pub birth: Option<(i64, u32)>,
}

impl RootIdentity {
    pub(super) fn read(fd: impl AsFd) -> Result<Self> {
        let stat = fs::fstat(&fd)?;
        let mount = fs::statx(
            fd,
            c"",
            AtFlags::EMPTY_PATH,
            StatxFlags::MNT_ID | StatxFlags::BTIME,
        )?;
        if mount.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
            return Err(Errno::OPNOTSUPP);
        }
        Ok(Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            mount: mount.stx_mnt_id,
            birth: (mount.stx_mask & StatxFlags::BTIME.bits() != 0)
                .then_some((mount.stx_btime.tv_sec, mount.stx_btime.tv_nsec)),
        })
    }
}

pub(super) struct OwnedRoot {
    pub parent: OwnedFd,
    pub name: OsString,
    pub fd: OwnedFd,
    pub identity: RootIdentity,
}

impl OwnedRoot {
    /// The parent is the coordinator's isolated namespace. Only this freshly created entry is
    /// adopted. An existing same-user directory gives no ownership.
    pub fn create(parent: impl AsFd, name: &OsStr) -> Result<Self> {
        let path = Path::new(name);
        if !matches!(path.components().next(), Some(Component::Normal(part)) if part == name) {
            return Err(Errno::INVAL);
        }
        let parent = rustix::io::fcntl_dupfd_cloexec(parent, 0)?;
        fs::mkdirat(&parent, name, Mode::RWXU)?;
        let fd = directory(&parent, path)?;
        let identity = RootIdentity::read(&fd)?;
        Ok(Self {
            parent,
            name: name.to_owned(),
            fd,
            identity,
        })
    }

    pub fn verify_name(&self) -> Result<()> {
        let current = directory(&self.parent, Path::new(&self.name))?;
        if RootIdentity::read(current)? != self.identity {
            return Err(Errno::STALE);
        }
        Ok(())
    }

    /// Move the retired tree out of its published name without overwriting a foreign entry.
    /// The parent must remain under the broker's exclusive mutation control.
    pub fn quarantine(&mut self, name: &OsStr) -> Result<()> {
        self.verify_name()?;
        fs::renameat_with(
            &self.parent,
            &self.name,
            &self.parent,
            name,
            RenameFlags::NOREPLACE,
        )?;
        self.name = name.to_owned();
        Ok(())
    }

    pub fn remove_empty(&self) -> Result<()> {
        self.verify_name()?;
        fs::unlinkat(&self.parent, &self.name, AtFlags::REMOVEDIR)
    }
}

pub(super) fn parent<'a>(root: &OwnedFd, path: &'a Path) -> Result<(OwnedFd, &'a OsStr)> {
    let name = path.file_name().ok_or(Errno::INVAL)?;
    let parent = path.parent().ok_or(Errno::INVAL)?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    Ok((directory(root, parent)?, name))
}
