//! Removes private producer trees after restoring owner access on their directories.

use rustix::fd::{AsFd, AsRawFd, OwnedFd};
use rustix::fs::{
    AtFlags, Dir, DirEntry, FileType, Mode, OFlags, ResolveFlags, Stat, chmodat, fchmod, fstat,
    open, openat, openat2, statat, unlinkat,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::path::Path;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) type OpenRun = fn(&OwnedFd, &OsStr) -> rustix::io::Result<OwnedFd>;

pub(super) fn open_run(parent: &OwnedFd, name: &OsStr) -> rustix::io::Result<OwnedFd> {
    open_subdir(parent, name)
}

/// Checks the same directory open the cleanup walk needs before anything can write raw output.
pub(super) fn probe(root: &Path, open_run: OpenRun) -> io::Result<()> {
    let root = open(root, DIRECTORY, Mode::empty())?;
    let directory = open_run(&root, OsStr::new("."))?;
    let stat = fstat(&directory)?;
    descriptor_reference(&directory, &stat).map_err(|why| {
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
                remove_entry(&run, &entry, true)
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
    clear_tree(&directory)?;
    let held = fstat(&directory)?;
    let named = statat(&root, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino) {
        return Err(Errno::STALE.into());
    }
    match unlinkat(&root, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

fn remove_entry(parent: &impl AsFd, entry: &DirEntry, producer: bool) -> io::Result<()> {
    let name = entry.file_name();
    let flags = match entry.file_type() {
        FileType::Directory | FileType::Unknown => {
            match open_subdir(parent, name) {
                Ok(directory) => clear_tree(&directory)?,
                Err(Errno::NOENT) => return Ok(()),
                Err(why @ (Errno::NOTDIR | Errno::LOOP)) => {
                    if producer
                        && !statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
                            FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
                        })
                    {
                        return Err(why.into());
                    }
                    return unlink(parent, name, AtFlags::empty());
                }
                Err(why) => return Err(why.into()),
            }
            AtFlags::REMOVEDIR
        }
        FileType::Symlink => AtFlags::empty(),
        _ if !producer => AtFlags::empty(),
        _ => return Err(Errno::NOTDIR.into()),
    };
    unlink(parent, name, flags)
}

fn clear_tree(directory: &impl AsFd) -> io::Result<()> {
    let mut result = Ok(());
    for entry in Dir::read_from(directory)? {
        let cleared = entry.map_err(io::Error::from).and_then(|entry| {
            if matches!(entry.file_name().to_bytes(), b"." | b"..") {
                Ok(())
            } else {
                remove_entry(directory, &entry, false)
            }
        });
        result = result.and(cleared);
    }
    result
}

fn open_subdir(parent: &impl AsFd, name: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
    // A bind mount can name directories outside the claim even when their owner and device match.
    let handle = openat2(
        parent,
        name,
        DIRECTORY | OFlags::PATH,
        Mode::empty(),
        ResolveFlags::NO_XDEV,
    )?;
    reopen_with_owner_access(&handle)
}

fn unlink(parent: &impl AsFd, name: &std::ffi::CStr, flags: AtFlags) -> io::Result<()> {
    match unlinkat(parent, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(why) => Err(why.into()),
    }
}

fn reopen_with_owner_access(handle: &impl AsFd) -> rustix::io::Result<OwnedFd> {
    let reopen = || openat(handle, c".", DIRECTORY, Mode::empty());
    let stat = fstat(handle)?;
    let access = Mode::RUSR | Mode::WUSR | Mode::XUSR;
    let mode = Mode::from_raw_mode(stat.st_mode);
    if stat.st_uid != rustix::process::geteuid().as_raw() || mode.contains(access) {
        return reopen();
    }
    match reopen() {
        Ok(directory) => {
            fchmod(&directory, mode | access)?;
            Ok(directory)
        }
        Err(Errno::ACCESS | Errno::PERM) => {
            let (descriptors, fd) = descriptor_reference(handle, &stat)?;
            chmodat(&descriptors, fd.as_str(), mode | access, AtFlags::empty())?;
            reopen()
        }
        Err(why) => Err(why),
    }
}

/// The kernel's procfs entry names the held descriptor even before it can be opened for reading.
fn descriptor_reference(
    directory: &impl AsFd,
    stat: &Stat,
) -> rustix::io::Result<(OwnedFd, String)> {
    let descriptors = open("/proc/self/fd", DIRECTORY, Mode::empty())?;
    let fd = directory.as_fd().as_raw_fd().to_string();
    let resolved = statat(&descriptors, fd.as_str(), AtFlags::empty())?;
    if resolved.st_dev != stat.st_dev || resolved.st_ino != stat.st_ino {
        return Err(Errno::STALE);
    }
    Ok((descriptors, fd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_walk_refuses_a_mount_boundary() {
        let parent = open("/", DIRECTORY, Mode::empty()).expect("filesystem root");
        assert!(matches!(open_subdir(&parent, c"proc"), Err(Errno::XDEV)));
    }
}
