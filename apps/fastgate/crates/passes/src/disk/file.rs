//! Durable writes inside a pinned folder. A new file is written whole under a temporary name,
//! flushed, renamed into place and then its folder is flushed, so a reader sees the whole file or
//! none of it. A mark is an exclusive create, flushed with its folder, so it exists once made.

use super::Folder;
use rustix::fd::AsRawFd;
use rustix::fs::{self, Mode, OFlags, RenameFlags, ResolveFlags};
use rustix::io::Errno;
use std::fs::File;
use std::io::{self, Write};

/// The points a publication passes, in order. A caller may stop at any of them to prove that a
/// writer killed there leaves nothing a reader takes for a published file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The bytes are written under the temporary name, not yet flushed.
    Written,
    /// The temporary file is flushed, not yet renamed.
    Flushed,
    /// The file has its final name, and its folder is not yet flushed.
    Renamed,
    /// The folder is flushed: the file survives a power cut.
    Durable,
}

const MARK: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

/// Creates `name` only when nothing has that name, writes `bytes` and flushes the file and the
/// folder. Returns whether this call made it. When another writer made it first, its entry stands
/// and both the existing file and its folder are flushed, so the mark is durable either way.
pub(crate) fn create_mark(folder: &Folder, name: &str, bytes: &[u8]) -> io::Result<bool> {
    finish_mark(folder, name, bytes, open_mark(folder, name)?)
}

/// Makes the name visible. The store's generation lock covers this step for pass marks.
pub(crate) fn open_mark(folder: &Folder, name: &str) -> io::Result<Option<File>> {
    match fs::openat2(folder.fd(), name, MARK, Mode::RUSR | Mode::WUSR, no_links()) {
        Ok(fd) => Ok(Some(File::from(fd))),
        Err(Errno::EXIST) => Ok(None),
        Err(why) => Err(why.into()),
    }
}

pub(crate) fn finish_mark(
    folder: &Folder,
    name: &str,
    bytes: &[u8],
    opened: Option<File>,
) -> io::Result<bool> {
    let made = match opened {
        Some(mut file) => {
            file.write_all(bytes)?;
            file.sync_all()?;
            true
        }
        None => {
            let existing = folder.open_file(name)?.ok_or(io::ErrorKind::NotFound)?;
            existing.sync_all()?;
            false
        }
    };
    folder.sync()?;
    Ok(made)
}

/// Publishes under a new name after a final admission check. The admission guard lives through
/// the rename only. A skipped write removes its temp file.
pub(crate) fn publish_new_if<Guard>(
    folder: &Folder,
    name: impl FnOnce() -> String,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    admit: impl FnOnce() -> io::Result<Option<Guard>>,
    step: &mut dyn FnMut(Step),
) -> io::Result<Option<String>> {
    put(folder, name, fill, RenameFlags::NOREPLACE, admit, step)
}

/// Replaces `name` with `bytes`, or makes it: a reader sees the old file or the new one, whole.
pub(crate) fn replace(folder: &Folder, name: &str, bytes: &[u8]) -> io::Result<()> {
    replace_from(folder, name, |file| file.write_all(bytes), &mut |_| {})
}

/// Replaces a file with a streamed, synced replacement.
pub(crate) fn replace_from(
    folder: &Folder,
    name: &str,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    step: &mut dyn FnMut(Step),
) -> io::Result<()> {
    replace_from_checked(folder, name, fill, || Ok(()), step)
}

/// Checks the caller's deadline again after flushing, before changing the live name.
pub(crate) fn replace_from_checked(
    folder: &Folder,
    name: &str,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    check: impl FnOnce() -> io::Result<()>,
    step: &mut dyn FnMut(Step),
) -> io::Result<()> {
    put(
        folder,
        || name,
        fill,
        RenameFlags::empty(),
        || check().map(Some),
        step,
    )?;
    Ok(())
}

fn put<Name: AsRef<str>, Guard>(
    folder: &Folder,
    name: impl FnOnce() -> Name,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    rename: RenameFlags,
    admit: impl FnOnce() -> io::Result<Option<Guard>>,
    step: &mut dyn FnMut(Step),
) -> io::Result<Option<Name>> {
    // The pinned folder's descriptor names it, so the temporary file lands in the same folder
    // even if its path was moved since it was pinned.
    let at = format!("/proc/self/fd/{}", folder.fd().as_raw_fd());
    let temp = tempfile::Builder::new()
        .prefix(&fastgate_home::atomic::temp_prefix())
        .tempfile_in(at)?;
    let (mut file, mut temp) = temp.into_parts();
    fill(&mut file)?;
    file.flush()?;
    step(Step::Written);
    file.sync_all()?;
    step(Step::Flushed);
    let from = temp
        .file_name()
        .ok_or_else(|| io::Error::other("a temporary file with no name"))?
        .to_owned();
    let name = name();
    let Some(guard) = admit()? else {
        return Ok(None);
    };
    let installed = fs::renameat_with(folder.fd(), &from, folder.fd(), name.as_ref(), rename);
    drop(guard);
    installed?;
    temp.disable_cleanup(true);
    step(Step::Renamed);
    folder.sync()?;
    step(Step::Durable);
    Ok(Some(name))
}

fn no_links() -> ResolveFlags {
    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV
}
