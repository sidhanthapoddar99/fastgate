use super::{Dir, Entry};
use crate::fs::file::FileId;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

pub(super) fn open(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

#[cfg(target_os = "linux")]
pub(super) fn open_unlinked(path: &Path) -> io::Result<File> {
    use rustix::fs::ResolveFlags;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let resolve = ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
    Ok(File::from(rustix::fs::openat2(
        rustix::fs::CWD,
        path,
        flags,
        Mode::empty(),
        resolve,
    )?))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn open_unlinked(path: &Path) -> io::Result<File> {
    open(path)
}

#[cfg(target_os = "linux")]
pub(super) fn folder_path(dir: &Dir) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    Ok(PathBuf::from(format!(
        "/proc/self/fd/{}",
        dir.held.as_raw_fd()
    )))
}

#[cfg(target_os = "macos")]
pub(super) fn folder_path(dir: &Dir) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let path = rustix::fs::getpath(&dir.held)?;
    Ok(PathBuf::from(std::ffi::OsString::from_vec(
        path.into_bytes(),
    )))
}

pub(super) fn create_new(dir: &Dir, name: &str) -> io::Result<File> {
    let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR;
    Ok(File::from(rustix::fs::openat(
        &dir.held, name, flags, mode,
    )?))
}

pub(super) fn rename_new(dir: &Dir, from: &str, to: &str) -> io::Result<()> {
    rustix::fs::renameat_with(&dir.held, from, &dir.held, to, RenameFlags::NOREPLACE)?;
    Ok(())
}

pub(super) fn remove(dir: &Dir, name: &str) -> io::Result<()> {
    rustix::fs::unlinkat(&dir.held, name, AtFlags::empty())?;
    Ok(())
}

pub(super) fn remove_folder(dir: &Dir, name: &str) -> io::Result<()> {
    rustix::fs::unlinkat(&dir.held, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

pub(super) fn entry_id(dir: &Dir, name: &str) -> io::Result<FileId> {
    let stat = rustix::fs::statat(&dir.held, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(FileId {
        device: stat.st_dev as u64,
        inode: stat.st_ino as u64,
    })
}

pub(super) fn sync(dir: &Dir) -> io::Result<()> {
    dir.held.sync_all()
}

pub(super) fn open_in(dir: &Dir, name: &str) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::openat(
        &dir.held,
        name,
        flags,
        Mode::empty(),
    )?))
}

pub(super) fn names(dir: &Dir) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(&dir.held)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        if let Ok(name) = std::str::from_utf8(bytes) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

pub(super) fn entry(dir: &Dir, name: &str) -> io::Result<Entry> {
    let stat = rustix::fs::statat(&dir.held, name, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok(Entry {
        plain_file: rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file(),
        modified_secs: stat.st_mtime as i64,
    })
}
