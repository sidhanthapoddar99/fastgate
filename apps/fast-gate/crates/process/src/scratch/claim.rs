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
/// The name a marker has between its writing and its rename or link to the marker's name.
const PLACING: &str = ".placing-";

/// Opens a file with no name in a root, only for writing.
type OpenUnnamed = fn(&Path) -> io::Result<File>;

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

    /// Writes the marker while `held` locks the root, opening every file it writes only for
    /// writing, so a policy that refuses reads cannot strand one. The content goes into a file
    /// with no name, so a placement the kernel refuses to open, or a writer that dies, leaves
    /// nothing in the root. A file system with no unnamed files gets a named `.placing-` file
    /// instead, which an error removes and the sweep removes after a writer that died.
    fn publish(&self, path: &Path, held: &RootLock, open: OpenUnnamed) -> io::Result<()> {
        let root = parent(path)?;
        held.covers(root)?;
        let marker = marker(path)?;
        match open(root) {
            Ok(file) => self.place_unnamed(file, root, &marker),
            Err(e) if no_unnamed_files(&e) => self.place_named(root, &marker),
            Err(e) => Err(io::Error::new(
                e.kind(),
                format!(
                    "scratch root {} refused an unnamed file: {e}",
                    root.display()
                ),
            )),
        }
    }

    /// A new marker is linked where none may exist. A replacement needs a name to be renamed
    /// over the marker whole, and has one only after its content is complete.
    fn place_unnamed(&self, mut file: File, root: &Path, marker: &Path) -> io::Result<()> {
        serde_json::to_writer(&mut file, self)?;
        match self.phase {
            Phase::Reserved => link(&file, marker),
            Phase::Bound { .. } => tempfile::Builder::new()
                .prefix(PLACING)
                .make_in(root, |name| link(&file, name))?
                .persist(marker)
                .map(drop)
                .map_err(|e| e.error),
        }
    }

    fn place_named(&self, root: &Path, marker: &Path) -> io::Result<()> {
        let placing = tempfile::Builder::new()
            .prefix(PLACING)
            .make_in(root, create_write_only)?;
        serde_json::to_writer(placing.as_file(), self)?;
        let placed = match self.phase {
            Phase::Reserved => placing.persist_noclobber(marker),
            Phase::Bound { .. } => placing.persist(marker),
        };
        placed.map(drop).map_err(|e| e.error)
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
/// A new file with no name in `root`, open only for writing.
fn unnamed(root: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE | libc::O_NOFOLLOW)
        .open(root)
}

/// The errors of a file system or kernel with no unnamed files: `EOPNOTSUPP` from the file
/// system, and `EISDIR` or `EINVAL` from a kernel that reads `O_TMPFILE` as a plain directory open.
fn no_unnamed_files(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL)
    )
}

/// Creates `name`, which must be new, open only for writing. When the kernel creates the file and
/// then refuses to open it, the name is removed: it is new and random, and the root lock is held,
/// so no other writer can own it.
fn create_write_only(name: &Path) -> io::Result<File> {
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(name);
    if let Err(e) = &created
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        let _ = fs::remove_file(name);
    }
    created
}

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
