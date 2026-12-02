//! Placing a small private file in a scratch root, such as a claim marker or the shared outputs'
//! owner record. Every file is opened only for writing, so a policy that refuses reads cannot
//! strand one, and the content is whole before the file has its final name. The content goes into
//! a file with no name, so a placement the kernel refuses to open, or a writer that dies, leaves
//! nothing in the root. A file system with no unnamed files gets a named `.placing-` file instead,
//! which an error removes and the sweep removes after a writer that died.

use super::{Kept, RootLock};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// The name a placed file has between its writing and its rename or link to its final name.
const PLACING: &str = ".placing-";

/// Opens a file with no name in a root, only for writing.
pub(super) type OpenUnnamed = fn(&Path) -> io::Result<File>;

/// Whether a placement must be new, or replaces a file that may exist, whole.
#[derive(Clone, Copy)]
pub(super) enum Replace {
    Never,
    Whole,
}

/// Places `target` in `root`, which `held` must lock, with the content `write` gives it.
pub(super) fn place(
    held: &RootLock,
    root: &Path,
    target: &Path,
    replace: Replace,
    open: OpenUnnamed,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    held.covers(root)?;
    match open(root) {
        Ok(mut file) => {
            write(&mut file)?;
            place_unnamed(&file, root, target, replace)
        }
        Err(e) if no_unnamed_files(&e) => place_named(root, target, replace, write),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!(
                "scratch root {} refused an unnamed file: {e}",
                root.display()
            ),
        )),
    }
}

/// A new file is linked where none may exist. A replacement needs a name to be renamed over the
/// old file whole, and has one only after its content is complete.
fn place_unnamed(file: &File, root: &Path, target: &Path, replace: Replace) -> io::Result<()> {
    match replace {
        Replace::Never => link(file, target),
        Replace::Whole => tempfile::Builder::new()
            .prefix(PLACING)
            .make_in(root, |name| link(file, name))?
            .persist(target)
            .map(drop)
            .map_err(|e| e.error),
    }
}

fn place_named(
    root: &Path,
    target: &Path,
    replace: Replace,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let mut placing = tempfile::Builder::new()
        .prefix(PLACING)
        .make_in(root, create_write_only)?;
    write(placing.as_file_mut())?;
    let placed = match replace {
        Replace::Never => placing.persist_noclobber(target),
        Replace::Whole => placing.persist(target),
    };
    placed.map(drop).map_err(|e| e.error)
}

/// A new file with no name in `root`, open only for writing.
pub(super) fn unnamed(root: &Path) -> io::Result<File> {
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

#[cfg(test)]
pub(super) mod confine;

pub(super) fn is_placing(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(PLACING.as_bytes())
}

/// Retires a `.placing-` entry a sweep found while `held` locks its root. Every placement holds
/// that lock, so the writer of a `.placing-` file is gone: a regular file of this user is removed.
/// Anything else, or a removal that fails, is kept and counted with its reason.
pub(super) fn retire_placing(path: &Path, held: &RootLock, kept: &mut Kept) {
    let root = path
        .parent()
        .ok_or_else(|| io::Error::other("scratch has no root"));
    let why = match root.and_then(|root| held.covers(root)) {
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
