use super::filesystem::ReadOnlySource;
use super::projection;
use crate::lanes::fs::{OwnedRoot, RootIdentity};
#[cfg(feature = "test-machine")]
mod fixture;
mod helper;
#[cfg(feature = "test-machine")]
pub use fixture::NoexecCheckout;

use fuser::BackgroundSession;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, FileType, Mode, OFlags, ResolveFlags, StatVfsMountFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

mod removal;
mod startup;
#[cfg(test)]
mod tests;
use removal::Removal;
pub(super) use startup::Bind;
#[cfg(test)]
pub(super) use startup::after_mount;
pub use startup::{MountIntent, PublicationStartupError};

pub(super) struct Mount {
    phase: Phase,
    session: Option<BackgroundSession>,
    connection: OwnedFd,
    location: Mountpoint,
    identity: RootIdentity,
}

enum Phase {
    Active(OwnedFd),
    Retiring(Removal),
}

impl Mount {
    #[cfg(test)]
    pub fn publish(source: ReadOnlySource, intent: &MountIntent) -> io::Result<Self> {
        startup::publish(source, intent, |_| Ok(()))
    }

    pub fn publish_claimed(
        source: ReadOnlySource,
        intent: &MountIntent,
        bind: impl FnMut(Bind) -> io::Result<()>,
    ) -> io::Result<Self> {
        startup::publish_claimed(source, intent, bind, |_| Ok(()))
    }

    pub fn identity(&self) -> RootIdentity {
        self.identity
    }

    pub fn path(&self) -> &Path {
        &self.location.path
    }

    pub fn label(&self) -> &str {
        &self.location.label
    }

    pub fn verify_name(&self) -> io::Result<()> {
        let Phase::Active(root) = &self.phase else {
            return Err(Errno::STALE.into());
        };
        verify_root(self.location.open_bound()?, root, self.identity)
    }

    pub fn verify_name_before(&self, deadline: Instant) -> io::Result<()> {
        let Phase::Active(root) = &self.phase else {
            return Err(Errno::STALE.into());
        };
        let root = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
        let parent = rustix::io::fcntl_dupfd_cloexec(&self.location.base.parent, 0)?;
        let name = self.location.base.name.clone();
        let path = self.location.path.clone();
        let identity = self.identity;
        fast_gate_observe::probe::within(deadline, move || {
            let current = open_bound(parent, &name, &path)?;
            verify_root(current, root, identity)
        })?
    }

    pub fn retire(&mut self) -> io::Result<()> {
        self.retire_with(Mountpoint::observe, helper::unmount)
    }

    #[cfg(test)]
    pub(super) fn retire_after_observation(&mut self, check: impl FnOnce()) -> io::Result<()> {
        let mut check = Some(check);
        self.retire_with(Mountpoint::observe, |path| {
            if let Some(check) = check.take() {
                check();
            }
            helper::unmount(path)
        })
    }

    fn retire_with(
        &mut self,
        observe: impl FnMut(&Mountpoint) -> io::Result<Option<u64>>,
        detach: impl FnMut(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        if matches!(self.phase, Phase::Active(_)) {
            self.phase = Phase::Retiring(Removal::Inspect(Some(self.identity.mount)));
        }
        let Phase::Retiring(removal) = &mut self.phase else {
            return Err(Errno::STALE.into());
        };
        removal.progress(
            &self.location,
            Some(&self.connection),
            &mut self.session,
            observe,
            detach,
        )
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
        if RootIdentity::durable(&parent_fd)? != intent.parent_identity() {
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
        projection::publication_mount(&self.path, &self.base.parent, &self.label)
    }

    fn observe_before(&self, end: std::time::Instant) -> io::Result<Option<u64>> {
        let path = self.path.clone();
        let label = self.label.clone();
        let parent = self.base.parent.try_clone()?;
        let cutoff = crate::bounded_io::MonotonicDeadline::from_instant(end)
            .ok_or(rustix::io::Errno::OVERFLOW)?;
        crate::bounded_io::read_before(cutoff, move || {
            projection::publication_mount(&path, &parent, &label)
        })
    }

    fn open_bound(&self) -> io::Result<OwnedFd> {
        open_bound(&self.base.parent, &self.base.name, &self.path)
    }
}

fn verify_root(current: impl AsFd, root: impl AsFd, identity: RootIdentity) -> io::Result<()> {
    if read_only_identity(current)? != identity || RootIdentity::read(root)? != identity {
        return Err(Errno::STALE.into());
    }
    Ok(())
}

fn open_bound(parent: impl AsFd, name: &OsStr, path: &Path) -> io::Result<OwnedFd> {
    fast_gate_process::sandbox::ViewRoot::verify_parent(path.parent().ok_or(Errno::INVAL)?)?;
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

fn open_mount(path: &Path) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?)
}

pub(in crate::lanes) fn recover_mount(
    _controller: &crate::lanes::journal::LockedRoot,
    intent: &crate::lanes::journal::Object,
) -> io::Result<()> {
    use crate::lanes::journal::Kind;
    let (label, pending) = match &intent.kind {
        Kind::Mount { label } => (label, false),
        Kind::MountPending { label } => (label, true),
        Kind::Stage => return Err(Errno::STALE.into()),
    };
    let path = intent.parent.join(&intent.name);
    let parent = intent.open_parent()?;
    let observed = projection::publication_mount(&path, &parent, label)?;
    let Some(active) = observed else {
        return Ok(());
    };
    if !pending {
        verify_detach_identity(intent.provider, active)?;
    }
    let result = helper::unmount(&path);
    if projection::publication_mount(&path, &parent, label)?.is_some() {
        return Err(result.err().unwrap_or_else(|| Errno::BUSY.into()));
    }
    Ok(())
}

fn verify_detach_identity(expected: Option<u64>, active: u64) -> io::Result<()> {
    if expected == Some(active) {
        Ok(())
    } else {
        Err(Errno::STALE.into())
    }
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
