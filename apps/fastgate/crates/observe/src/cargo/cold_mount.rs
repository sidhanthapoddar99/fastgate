//! A target that starts empty and stays under the same cache mount.

mod receiving;
#[cfg(test)]
mod tests;
pub use receiving::CargoMountView;

use super::{LINKS, PATH, can_move_directory, directory, invalid};
use crate::{Act, Base, Follow, Question};
use fastgate_tree::FileSystemKind;
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, StatxFlags};
use std::io;
use std::path::{Component, Path, PathBuf};

const UNIQUE_MOUNT: StatxFlags = StatxFlags::from_bits_retain(nix::libc::STATX_MNT_ID_UNIQUE);
const FIELDS: StatxFlags = UNIQUE_MOUNT.union(StatxFlags::BTIME);
const BELOW: ResolveFlags = LINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

/// Records the exact cache directory and empty build target used by a native Cargo launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColdCargoMount {
    target: PathBuf,
    profile: String,
    parent: Identity,
    directory: Identity,
    filesystem: FileSystemKind,
    calls: Vec<(u64, u32)>,
    setup_stat: Option<(u64, u32)>,
    disrupted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    inode: u64,
    mount: u64,
    born: (i64, u32),
    uid: u32,
    gid: u32,
    mode: u32,
}

impl Identity {
    fn of(fd: impl AsFd) -> io::Result<Self> {
        let stat = fs::fstat(&fd)?;
        let mount = fs::statx(fd, "", AtFlags::EMPTY_PATH, FIELDS)?;
        if mount.stx_mask & FIELDS.bits() != FIELDS.bits() || mount.stx_mnt_id == 0 {
            return Err(invalid());
        }
        Ok(Self {
            dev: stat.st_dev,
            inode: stat.st_ino,
            mount: mount.stx_mnt_id,
            born: (mount.stx_btime.tv_sec, mount.stx_btime.tv_nsec),
            uid: stat.st_uid,
            gid: stat.st_gid,
            mode: stat.st_mode,
        })
    }

    fn protected(&self) -> bool {
        self.uid == rustix::process::geteuid().as_raw() && self.mode & 0o7777 == 0o700
    }
}

impl ColdCargoMount {
    /// Creates the exact output directory below the pinned cache parent. An existing name
    /// cannot qualify, even when it happens to be empty.
    pub fn create(target: &Path, profile: &str) -> io::Result<Self> {
        let parent = parent(target)?;
        let root = directory(parent)?;
        let name = target.file_name().ok_or_else(invalid)?;
        let owner = Identity::of(&root)?;
        if !one_name(Path::new(profile)) || !owner.protected() {
            return Err(invalid());
        }
        fs::mkdirat(&root, name, Mode::from_raw_mode(0o700))?;
        let opened = below(&root, Path::new(name), OFlags::RDONLY | OFlags::DIRECTORY)?;
        let identity = Identity::of(&opened)?;
        if !identity.protected() || !empty(opened)? {
            return Err(invalid());
        }
        let sync = below(&root, Path::new("."), OFlags::RDONLY | OFlags::DIRECTORY)?;
        fs::fsync(sync)?;
        Ok(Self {
            target: target.to_owned(),
            profile: profile.to_owned(),
            parent: owner,
            directory: identity,
            filesystem: filesystem(&root)?,
            calls: Vec::new(),
            setup_stat: None,
            disrupted: false,
        })
    }

    /// The empty output root opened for tracing must still be the one this launcher created.
    pub(crate) fn verify_start(&self) -> io::Result<bool> {
        empty(self.open_target(OFlags::RDONLY)?)
    }

    /// The declared target before it gained any build output.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// The filesystem that held the target when Fastgate created it.
    pub fn filesystem(&self) -> FileSystemKind {
        self.filesystem
    }

    pub(crate) fn observe_topology(&mut self, call: &Question, path: &Path) {
        if call.act != Act::Change || !call.outcome.is_ok() || call.is_advisory_lock() {
            return;
        }
        let direct = self.target.starts_with(path)
            || call
                .kernel
                .as_ref()
                .and_then(crate::Kernel::path)
                .is_some_and(|actual| self.target.starts_with(actual));
        let alias = can_move_directory(call)
            && (path.components().any(|part| part == Component::ParentDir)
                || path.file_name().is_some_and(|name| {
                    self.target
                        .ancestors()
                        .any(|ancestor| ancestor.file_name() == Some(name))
                }));
        self.disrupted |= direct || alias;
    }

    pub(crate) fn observe_setup(&mut self, call: &Question, path: &Path, cargo: bool) {
        if path == self.target {
            if call.act == Act::ReadLink && call.outcome.errno() == Some("EINVAL") {
                self.record_call(call.order, call.pid);
            } else if cargo
                && call.call == "statx"
                && call.outcome.is_ok()
                && call.flags == "AT_STATX_SYNC_AS_STAT"
                && matches!(call.base, Base::Root)
                && call.follow == Follow::Follow
            {
                self.setup_stat = Some((call.order, call.pid));
            }
        } else if cargo
            && matches!(call.call, "mkdir" | "mkdirat")
            && call.outcome.is_ok()
            && path.strip_prefix(&self.target).ok() == Some(Path::new(&self.profile))
            && let Some((order, pid)) = self.setup_stat.take()
            && pid == call.pid
        {
            // Cargo checks the output root just before it creates the profile directory.
            self.record_call(order, pid);
        }
    }

    /// Associates a query with this observation. Only verified Cargo filesystem queries qualify.
    pub fn record_call(&mut self, order: u64, pid: u32) {
        self.calls.push((order, pid));
    }

    pub(crate) fn renumber(&mut self, lines: &[u64]) {
        for (order, _) in &mut self.calls {
            *order = lines.partition_point(|&line| line < *order) as u64;
        }
        self.calls.sort_unstable();
        self.calls.dedup();
    }

    /// Joins a child log's covered queries into the parent log's order space.
    pub fn shift_orders(&mut self, offset: u64) -> Option<()> {
        for (order, _) in &mut self.calls {
            *order = order.checked_add(offset)?;
        }
        Some(())
    }

    /// Retire the optional probe against its original directory and cache parent. The open
    /// beneath the original directory stays on the same mount and follows no component links.
    pub fn checked_anchor(
        &self,
        order: u64,
        pid: u32,
        path: &Path,
    ) -> io::Result<Option<(&Path, u64)>> {
        if self.calls.binary_search(&(order, pid)).is_err() {
            return Ok(None);
        }
        if self.disrupted {
            return Err(invalid());
        }
        let target = self.open_target(PATH)?;
        self.verify_leaf(&target, path)?;
        Ok(Some((parent(&self.target)?, self.parent.mount)))
    }

    fn open_target(&self, flags: OFlags) -> io::Result<OwnedFd> {
        let root = directory(parent(&self.target)?)?;
        let name = self.target.file_name().ok_or_else(invalid)?;
        let target = below(&root, Path::new(name), flags | OFlags::DIRECTORY)?;
        if Identity::of(&root)? != self.parent
            || Identity::of(&target)? != self.directory
            || filesystem(&root)? != self.filesystem
        {
            return Err(invalid());
        }
        Ok(target)
    }

    fn verify_leaf(&self, target: &OwnedFd, path: &Path) -> io::Result<()> {
        let name = path.strip_prefix(&self.target).map_err(|_| invalid())?;
        let profile = Path::new(&self.profile);
        let mut parts = name.components();
        let kind = match (parts.next(), parts.next(), parts.next()) {
            (None, None, None) => return Ok(()),
            (Some(Component::Normal(part)), None, None) if part == profile => FileType::Directory,
            (Some(Component::Normal(part)), None, None) if part == ".cargo-build-lock" => {
                FileType::RegularFile
            }
            (Some(Component::Normal(part)), Some(Component::Normal(file)), None)
                if part == profile
                    && matches!(file.to_str(), Some(".cargo-build-lock" | ".cargo-lock")) =>
            {
                FileType::RegularFile
            }
            _ => return Err(invalid()),
        };
        let stat = fs::fstat(below(target, name, PATH)?)?;
        if FileType::from_raw_mode(stat.st_mode) != kind
            || kind == FileType::RegularFile && stat.st_nlink != 1
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.target
            .capacity()
            .saturating_add(self.profile.capacity())
            .saturating_add(
                self.calls
                    .capacity()
                    .saturating_mul(size_of::<(u64, u32)>()),
            )
    }
}

fn filesystem(fd: impl AsFd) -> io::Result<FileSystemKind> {
    let stat = fs::fstatfs(fd)?;
    Ok(FileSystemKind {
        magic: stat.f_type as u64,
        flags: stat.f_flags as u64,
    })
}

fn empty(opened: OwnedFd) -> io::Result<bool> {
    let before = fs::fstat(&opened)?;
    let mut dir = Dir::new(opened)?;
    for entry in &mut dir {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Ok(false);
        }
    }
    let after = fs::fstat(dir.fd()?)?;
    Ok((before.st_ctime, before.st_ctime_nsec) == (after.st_ctime, after.st_ctime_nsec))
}

fn below(fd: impl AsFd, name: &Path, flags: OFlags) -> io::Result<OwnedFd> {
    Ok(fs::openat2(
        fd,
        name,
        flags | OFlags::CLOEXEC,
        Mode::empty(),
        BELOW,
    )?)
}

fn parent(target: &Path) -> io::Result<&Path> {
    let parent = target.parent().ok_or_else(invalid)?;
    if !target.is_absolute()
        || target.components().any(|part| part == Component::ParentDir)
        || crate::forbidden(target)
        || parent.file_name().is_none()
    {
        return Err(invalid());
    }
    Ok(parent)
}

fn one_name(path: &Path) -> bool {
    matches!(
        path.components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    )
}
