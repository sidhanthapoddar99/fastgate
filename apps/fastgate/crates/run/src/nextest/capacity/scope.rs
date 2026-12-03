//! Pin the enclosing cgroup and inspect its known child slices for retirement.

use fastgate_process::{cgroup::retirement_file, deadline::MonotonicDeadline};
use fastgate_queue::machine::cgroup;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DIRECTORY: OFlags = OFlags::PATH
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Scope {
    pub(super) fn enclosing() -> Result<Self, String> {
        let own = cgroup::own().map_err(|e| e.cause.clone())?;
        let path = own
            .parent()
            .filter(|p| p.extension().is_some_and(|ext| ext == "slice"))
            .ok_or("the gate worker is outside its enclosing slice")?;
        let dir = fs::open(path, DIRECTORY, Mode::empty()).map_err(|e| e.to_string())?;
        let stat = fs::fstat(&dir).map_err(|e| e.to_string())?;
        if !is_cgroup(&dir)
            || cgroup::memory(path).map_err(|e| e.cause.clone())?.is_none()
            || read(&dir, "memory.swap.max").is_none_or(|swap| swap.trim() != "0")
        {
            return Err("the gate worker has no hard, swap-free enclosing cgroup".into());
        }
        Ok(Self {
            path: path.to_owned(),
            device: stat.st_dev,
            inode: stat.st_ino,
        })
    }

    pub(super) fn expected(&self, batch: &str, lane: &str) -> Result<PathBuf, String> {
        let stem = self
            .path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("the gate worker's slice has no unit name")?;
        Ok(self.path.join(format!("{stem}-ladder{batch}{lane}.slice")))
    }

    fn contains(&self, peer: &Path) -> bool {
        let Some(stem) = self.path.file_stem().and_then(|name| name.to_str()) else {
            return false;
        };
        peer.parent() == Some(self.path.as_path())
            && peer.extension().is_some_and(|ext| ext == "slice")
            && peer
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(stem))
                .is_some_and(|suffix| suffix.starts_with('-') && suffix.len() > 1)
    }

    pub(super) fn empty(&self, peers: &[PathBuf]) -> bool {
        let Some(parent) = self.open() else {
            return false;
        };
        !peers.is_empty()
            && peers.iter().all(|path| {
                if !self.contains(path) {
                    return false;
                }
                let dir = path
                    .file_name()
                    .and_then(|name| fs::openat(&parent, name, DIRECTORY, Mode::empty()).ok());
                dir.and_then(|dir| read(&dir, "cgroup.events"))
                    .is_some_and(|events| {
                        let mut fields =
                            events.lines().filter(|line| line.starts_with("populated "));
                        fields.next() == Some("populated 0") && fields.next().is_none()
                    })
            })
    }

    fn open(&self) -> Option<OwnedFd> {
        let dir = fs::open(&self.path, DIRECTORY, Mode::empty()).ok()?;
        let stat = fs::fstat(&dir).ok()?;
        (is_cgroup(&dir)
            && stat.st_dev == self.device
            && stat.st_ino == self.inode
            && stat.st_nlink != 0)
            .then_some(dir)
    }

    #[cfg(test)]
    pub(super) fn fixture(path: PathBuf) -> Self {
        Self {
            path,
            device: 0,
            inode: 0,
        }
    }
}

fn is_cgroup(dir: &OwnedFd) -> bool {
    fs::fstatfs(dir).is_ok_and(|stat| stat.f_type == libc::CGROUP2_SUPER_MAGIC)
}

fn read(dir: &OwnedFd, name: &str) -> Option<String> {
    let deadline = MonotonicDeadline::after(Duration::from_millis(200))?;
    retirement_file(dir, name, deadline).ok().flatten()
}
