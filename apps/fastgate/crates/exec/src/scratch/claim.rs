//! An external claim stays in the root through mkdir, producer use, and directory removal.
//! The root lock serializes publishing and sweeping the claim.

use super::place::{OpenUnnamed, Replace, place, unnamed};
use super::{RootLock, check_private};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub(super) const PREFIX: &str = ".claim-";

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Phase {
    Reserved,
    Bound { device: u64, inode: u64 },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Claim {
    name: String,
    phase: Phase,
}

impl Claim {
    pub(super) fn reserve(path: &Path, held: &RootLock) -> io::Result<Self> {
        Self::reserve_with(path, held, unnamed)
    }

    fn reserve_with(path: &Path, held: &RootLock, open: OpenUnnamed) -> io::Result<Self> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|name| valid(name))
            .ok_or_else(|| io::Error::other("invalid scratch run ID"))?;
        match path.symlink_metadata() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) => return Err(e),
        }
        let claim = Self {
            name: name.to_owned(),
            phase: Phase::Reserved,
        };
        claim.publish(path, held, open)?;
        Ok(claim)
    }

    pub(super) fn bind(&mut self, path: &Path, held: &RootLock) -> io::Result<()> {
        self.bind_with(path, held, unnamed)
    }

    fn bind_with(&mut self, path: &Path, held: &RootLock, open: OpenUnnamed) -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        check_private(path)?;
        self.phase = Phase::Bound {
            device: meta.dev(),
            inode: meta.ino(),
        };
        self.publish(path, held, open)
    }

    /// Writes the marker while `held` locks the root, as every placement in the root is written.
    fn publish(&self, path: &Path, held: &RootLock, open: OpenUnnamed) -> io::Result<()> {
        let replace = match self.phase {
            Phase::Reserved => Replace::Never,
            Phase::Bound { .. } => Replace::Whole,
        };
        place(held, parent(path)?, &marker(path)?, replace, open, |file| {
            serde_json::to_writer(file, self).map_err(io::Error::from)
        })
    }

    pub(super) fn read(path: &Path) -> io::Result<Option<Self>> {
        let file = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(marker(path)?)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("invalid scratch claim file"));
        }
        let claim: Self = serde_json::from_reader(file.take(4096))?;
        if !valid(&claim.name) || !path.ends_with(&claim.name) {
            return Err(io::Error::other("scratch claim names a different run"));
        }
        Ok(Some(claim))
    }

    pub(super) fn owns(&self, identity: (u64, u64)) -> bool {
        matches!(self.phase, Phase::Bound { device, inode } if (device, inode) == identity)
    }

    /// False when the sweep completed an interrupted reservation or removed a leftover claim.
    pub(super) fn needs_recovery(&self, path: &Path) -> io::Result<bool> {
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                release(path)?;
                return Ok(false);
            }
            Err(e) => return Err(e),
        };
        check_private(path)?;
        match self.phase {
            Phase::Reserved => {
                // No producer or cleanup lock can exist before the inode is recorded.
                remove_empty(path)?;
                Ok(false)
            }
            Phase::Bound { device, inode } if (meta.dev(), meta.ino()) == (device, inode) => {
                Ok(true)
            }
            _ => Err(io::Error::other(
                "scratch claim has a different directory inode",
            )),
        }
    }
}

/// Gives the unnamed `file` the name `to`, which must not exist yet.
fn valid(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(part)) if part == name)
        && components.next().is_none()
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("scratch has no root"))
}

pub(super) fn marker(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("scratch has no valid run ID"))?;
    Ok(parent(path)?.join(format!("{PREFIX}{name}")))
}

pub(super) fn release(path: &Path) -> io::Result<()> {
    match fs::remove_file(marker(path)?) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn remove_empty(path: &Path) -> io::Result<()> {
    fs::remove_dir(path)?;
    release(path)
}

#[cfg(test)]
mod tests;
