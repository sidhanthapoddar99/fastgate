//! The Unix folder: every call is relative to a descriptor opened without following a link.

use super::Claimed;
use crate::fs::file::id_from_stat;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) fn claim(path: &Path) -> Result<Claimed, String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(|e| format!("{} could not be made this run's own: {e}", path.display()))?;
    let fd = open_path(path)?;
    claimed(path.to_owned(), &fd)
}

pub(super) fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Claimed, String> {
    let fd = open_path(path)?;
    let st = stat_of(&fd, path)?;
    let id = id_from_stat(&st);
    if (id.device, id.inode) != identity || st.st_uid != owner() || st.st_mode & 0o077 != 0 {
        return Err(format!(
            "{} is no longer this invocation's private folder",
            path.display()
        ));
    }
    claimed(path.to_owned(), &fd)
}

pub(super) fn open_private(path: &Path) -> Result<Claimed, String> {
    let fd = open_path(path)?;
    let st = stat_of(&fd, path)?;
    if st.st_uid != owner() || st.st_mode & 0o077 != 0 {
        return Err(format!("{} is not a private run folder", path.display()));
    }
    claimed(path.to_owned(), &fd)
}

fn owner() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn claimed(path: PathBuf, fd: &OwnedFd) -> Result<Claimed, String> {
    let st = stat_of(fd, &path)?;
    Ok(Claimed {
        path,
        id: id_from_stat(&st),
        uid: st.st_uid,
    })
}

pub(super) fn claim_child(folder: &Claimed, name: &str) -> Result<Claimed, String> {
    file_name(name)?;
    let dir = open(folder)?;
    let path = folder.path.join(name);
    let failed = |e: Errno| {
        format!(
            "{} could not be made this run's own: {}",
            path.display(),
            errno(e)
        )
    };
    rustix::fs::mkdirat(&dir, name, Mode::RWXU).map_err(failed)?;
    let fd = rustix::fs::openat(&dir, name, DIRECTORY, Mode::empty()).map_err(failed)?;
    claimed(path, &fd)
}

pub(super) fn new_file(folder: &Claimed, name: &str) -> Result<File, String> {
    file_name(name)?;
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(&open(folder)?, name, flags, Mode::RUSR | Mode::WUSR)
        .map(File::from)
        .map_err(|e| {
            format!(
                "the log {} could not be created: {}",
                folder.path.join(name).display(),
                errno(e)
            )
        })
}

pub(super) fn read_bounded(
    folder: &Claimed,
    name: &str,
    max: usize,
) -> Result<Option<Vec<u8>>, String> {
    file_name(name)?;
    let dir = open(folder)?;
    let shown = folder.path.join(name);
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(&dir, name, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP) => {
            return Err(format!(
                "{} is a link, not a file a child wrote",
                shown.display()
            ));
        }
        Err(e) => return Err(format!("{}: {}", shown.display(), errno(e))),
    };
    let st = stat_of(&fd, &shown)?;
    own(folder, &st, &shown)?;
    let mut bytes = Vec::new();
    File::from(fd)
        .take((max as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", shown.display()))?;
    if bytes.len() > max {
        return Err(format!("{} exceeded the record limit", shown.display()));
    }
    Ok(Some(bytes))
}

pub(super) fn replace(folder: &Claimed, name: &str, bytes: &[u8]) -> Result<(), String> {
    file_name(name)?;
    let dir = open(folder)?;
    let shown = folder.path.join(name);
    let fresh = format!(".{name}.fastgate-new");
    let _ = rustix::fs::unlinkat(&dir, fresh.as_str(), AtFlags::empty());
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::openat(&dir, fresh.as_str(), flags, Mode::RUSR | Mode::WUSR)
        .map_err(|e| format!("{} could not be written: {}", shown.display(), errno(e)))?;
    let mut file = File::from(fd);
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("{} could not be written: {e}", shown.display()))?;
    rustix::fs::renameat(&dir, fresh.as_str(), &dir, name)
        .map_err(|e| format!("{} could not be written: {}", shown.display(), errno(e)))
}

pub(super) fn remove(folder: &Claimed, name: &str) -> Result<(), String> {
    match rustix::fs::unlinkat(&open(folder)?, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(format!(
            "{} could not be removed: {}",
            folder.path.join(name).display(),
            errno(e)
        )),
    }
}

/// The folder, opened without following a link, and checked to be the one that was made.
fn open(folder: &Claimed) -> Result<OwnedFd, String> {
    let fd = open_path(&folder.path)?;
    let st = stat_of(&fd, &folder.path)?;
    if id_from_stat(&st) != folder.id {
        return Err(format!(
            "{} is no longer the folder this run made",
            folder.path.display()
        ));
    }
    Ok(fd)
}

fn open_path(path: &Path) -> Result<OwnedFd, String> {
    rustix::fs::open(path, DIRECTORY, Mode::empty())
        .map_err(|e| format!("{} could not be opened: {}", path.display(), errno(e)))
}

/// Whether the file `st` is one a child wrote: a regular file of the folder's owner with one name.
fn own(folder: &Claimed, st: &Stat, shown: &Path) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("{} {why}", shown.display()));
    if !FileType::from_raw_mode(st.st_mode).is_file() {
        return refuse("is not a regular file");
    }
    if st.st_uid != folder.uid {
        return refuse("belongs to another user than its folder");
    }
    if st.st_nlink != 1 {
        return refuse("has another name too, so it may be a file from elsewhere");
    }
    Ok(())
}

fn file_name(name: &str) -> Result<(), String> {
    if Path::new(name).file_name() != Some(OsStr::new(name)) {
        return Err("a run artifact needs a single file name".to_owned());
    }
    Ok(())
}

fn stat_of(fd: &OwnedFd, shown: &Path) -> Result<Stat, String> {
    rustix::fs::fstat(fd)
        .map_err(|e| format!("{} could not be looked at: {}", shown.display(), errno(e)))
}

/// An OS error in the words this folder's faults have always used: the error's name, then what it
/// means, as in "ENOENT: No such file or directory".
fn errno(e: Errno) -> nix::errno::Errno {
    nix::errno::Errno::from_raw(e.raw_os_error())
}
