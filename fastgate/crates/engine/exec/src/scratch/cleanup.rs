//! Removes private producer trees after restoring owner access on their directories.

use fastgate_base::fs::tree::{self, DIRECTORY};
use rustix::fd::OwnedFd;
use rustix::fs::{AtFlags, Dir, DirEntry, FileType, Mode, fstat, open, statat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

pub(super) type OpenRun = fn(&OwnedFd, &OsStr) -> rustix::io::Result<OwnedFd>;

pub(super) fn open_run(parent: &OwnedFd, name: &OsStr) -> rustix::io::Result<OwnedFd> {
    tree::open_to_clear(parent, name)
}

/// Checks the same directory open the cleanup walk needs before anything can write raw output.
pub(super) fn probe(root: &Path, open_run: OpenRun) -> io::Result<()> {
    let root = open(root, DIRECTORY, Mode::empty())?;
    let directory = open_run(&root, OsStr::new("."))?;
    let stat = fstat(&directory)?;
    tree::descriptor_reference(&directory, &stat).map_err(|why| {
        io::Error::other(format!(
            "cannot verify /proc/self/fd for owner access repair: {why}"
        ))
    })?;
    Ok(())
}

/// Clears only producer directories. The caller has the run lock and has verified the claim.
pub(super) fn clear_producers(path: &Path, open_run: OpenRun) -> io::Result<()> {
    let root = path
        .parent()
        .ok_or_else(|| io::Error::other("scratch has no root"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("scratch has no run ID"))?;
    let run = match open_run(&open(root, DIRECTORY, Mode::empty())?, name) {
        Err(Errno::NOENT) => return Ok(()),
        other => other?,
    };
    let mut result = Ok(());
    for entry in Dir::read_from(&run)? {
        let cleared = entry.map_err(io::Error::from).and_then(|entry| {
            if entry.file_name().to_bytes().starts_with(b"producer-") {
                remove_producer(&run, &entry)
            } else {
                Ok(())
            }
        });
        result = result.and(cleared);
    }
    result
}

/// Removes the verified directory without following links or crossing a mount.
pub(super) fn remove_run(path: &Path, open_run: OpenRun) -> io::Result<()> {
    let root = path
        .parent()
        .ok_or_else(|| io::Error::other("scratch has no root"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("scratch has no run ID"))?;
    let root = open(root, DIRECTORY, Mode::empty())?;
    let directory = match open_run(&root, name) {
        Err(Errno::NOENT) => return Ok(()),
        other => other?,
    };
    tree::clear(&directory)?;
    let held = fstat(&directory)?;
    let named = statat(&root, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino) {
        return Err(Errno::STALE.into());
    }
    tree::unlink(&root, name, AtFlags::REMOVEDIR)
}

/// Removes a producer's folder, or a link in its place. Anything else there is not a producer's, so
/// it stays and is an error.
fn remove_producer(run: &OwnedFd, entry: &DirEntry) -> io::Result<()> {
    let name = entry.file_name();
    let is_link = || {
        statat(run, name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink)
    };
    match entry.file_type() {
        FileType::Directory | FileType::Unknown => match tree::open_to_clear(run, name) {
            Ok(directory) => {
                tree::clear(&directory)?;
                tree::unlink(run, name, AtFlags::REMOVEDIR)
            }
            Err(Errno::NOENT) => Ok(()),
            Err(Errno::NOTDIR | Errno::LOOP) if is_link() => {
                tree::unlink(run, name, AtFlags::empty())
            }
            Err(why) => Err(why.into()),
        },
        FileType::Symlink => tree::unlink(run, name, AtFlags::empty()),
        _ => Err(Errno::NOTDIR.into()),
    }
}
