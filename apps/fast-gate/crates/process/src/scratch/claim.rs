//! An external claim stays in the root through mkdir, producer use, and directory removal.
//! The root lock serializes publishing and sweeping the claim.

use super::{Kept, RootLock, check_private};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub(super) const PREFIX: &str = ".claim-";
/// The name a replacement marker has between its link and its rename over the marker.
const PLACING: &str = ".placing-";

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
        claim.publish(path, held)?;
        Ok(claim)
    }

    pub(super) fn bind(&mut self, path: &Path, held: &RootLock) -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        check_private(path)?;
        self.phase = Phase::Bound {
            device: meta.dev(),
            inode: meta.ino(),
        };
        self.publish(path, held)
    }

    /// Writes the marker while `held` locks the root. The content goes into a file with no name,
    /// opened only for writing, so a placement the kernel refuses to open, or a writer that dies
    /// before the link, leaves nothing in the root. A new marker is linked where none may exist;
    /// a replacement needs a name to be renamed over the marker whole, and has one only after its
    /// content is complete.
    fn publish(&self, path: &Path, held: &RootLock) -> io::Result<()> {
        let root = parent(path)?;
        held.covers(root)?;
        let marker = marker(path)?;
        let mut file = OpenOptions::new()
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_TMPFILE | libc::O_NOFOLLOW)
            .open(root)?;
        serde_json::to_writer(&mut file, self)?;
        match self.phase {
            Phase::Reserved => link(&file, &marker),
            Phase::Bound { .. } => tempfile::Builder::new()
                .prefix(PLACING)
                .make_in(root, |name| link(&file, name))?
                .persist(&marker)
                .map_err(|e| e.error),
        }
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
fn link(file: &File, to: &Path) -> io::Result<()> {
    let from = format!("/proc/self/fd/{}", file.as_raw_fd());
    rustix::fs::linkat(
        rustix::fs::CWD,
        from.as_str(),
        rustix::fs::CWD,
        to,
        rustix::fs::AtFlags::SYMLINK_FOLLOW,
    )
    .map_err(io::Error::from)
}

pub(super) fn is_placing(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(PLACING.as_bytes())
}

/// Removes the `.placing-` file at `path`. Every placement holds the root lock while its file has
/// a name, and the sweep holds that lock now, so the file's writer is gone and nothing reads it.
/// Only a regular file of this user is removed; anything else is kept and counted, never touched.
pub(super) fn retire_placing(path: &Path, held: &RootLock, kept: &mut Kept) {
    let why = match parent(path).and_then(|root| held.covers(root)) {
        Err(e) => format!("could not be proved left: {e}"),
        Ok(()) => match path.symlink_metadata() {
            Ok(meta) if meta.is_file() && meta.uid() == rustix::process::geteuid().as_raw() => {
                match fs::remove_file(path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        format!("could not be removed: {e}")
                    }
                    _ => return,
                }
            }
            Ok(_) => "not a file a placement writes".to_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return,
            Err(e) => format!("could not be read: {e}"),
        },
    };
    kept.placement(path, why);
}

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
