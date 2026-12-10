use super::Dir;
use crate::fs::file::FileId;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use std::fs::File;
use std::io;
use std::path::Path;

pub(super) fn open(path: &Path) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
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
