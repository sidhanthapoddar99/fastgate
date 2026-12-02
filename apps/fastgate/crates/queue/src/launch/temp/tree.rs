//! Descriptor-relative reads and cleanup of claimed files. Neither operation crosses a mount
//! or follows a symlink. Measurement makes no changes to the producer's files.

use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags};
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const WITHIN: ResolveFlags = ResolveFlags::NO_XDEV.union(ResolveFlags::NO_SYMLINKS);

pub(super) fn open_dir(path: &Path) -> Result<OwnedFd> {
    fs::open(path, DIRECTORY, Mode::empty())
}

pub(super) fn subdir(parent: &OwnedFd, name: &OsStr) -> Result<OwnedFd> {
    fs::openat2(parent, name, DIRECTORY, Mode::empty(), WITHIN)
}

/// A partial walk still gives a lower bound. Keep reading accessible siblings so their bytes
/// can prove a cap violation even when the whole root cannot be measured.
#[derive(Default)]
pub(super) struct Sample {
    pub bytes: u64,
    pub unreadable: Option<(PathBuf, PathBuf)>,
}

impl Sample {
    pub fn unreadable(&mut self, root: &Path, path: &Path) {
        if self.unreadable.is_none() {
            self.unreadable = Some((root.to_owned(), path.to_owned()));
        }
    }

    pub fn walk(&mut self, directory: &OwnedFd, root: &Path, limit: u64) {
        self.visit(directory, root, &mut root.to_owned(), limit);
    }

    fn visit(&mut self, directory: &OwnedFd, root: &Path, path: &mut PathBuf, limit: u64) {
        let Ok(entries) = Dir::read_from(directory) else {
            self.unreadable(root, path);
            return;
        };
        for item in entries {
            let Ok(item) = item else {
                self.unreadable(root, path);
                break;
            };
            let name = item.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let name = OsStr::from_bytes(name.to_bytes());
            path.push(name);
            self.account(directory, name, root, path, limit);
            path.pop();
            if self.bytes > limit {
                break;
            }
        }
    }

    fn account(
        &mut self,
        directory: &OwnedFd,
        name: &OsStr,
        root: &Path,
        path: &mut PathBuf,
        limit: u64,
    ) {
        let stat = match fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return,
            Err(_) => {
                self.unreadable(root, path);
                return;
            }
        };
        let blocks = u64::try_from(stat.st_blocks).unwrap_or(0);
        self.bytes = self.bytes.saturating_add(blocks.saturating_mul(512));
        if self.bytes <= limit && FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            match subdir(directory, name) {
                Ok(sub) => self.visit(&sub, root, path, limit),
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => {}
                Err(_) => self.unreadable(root, path),
            }
        }
    }
}

pub(super) fn clear(directory: &OwnedFd) -> Result<()> {
    for item in Dir::read_from(directory)? {
        let item = item?;
        let bytes = item.file_name().to_bytes();
        if matches!(bytes, b"." | b"..") {
            continue;
        }
        let name = OsStr::from_bytes(bytes);
        if matches!(item.file_type(), FileType::Directory | FileType::Unknown) {
            match open_for_cleanup(directory, name) {
                Ok(child) => {
                    clear(&child)?;
                    unlink(directory, name, AtFlags::REMOVEDIR)?;
                    continue;
                }
                Err(Errno::NOENT) => continue,
                Err(Errno::NOTDIR | Errno::LOOP) => {}
                Err(e) => return Err(e),
            }
        }
        unlink(directory, name, AtFlags::empty())?;
    }
    Ok(())
}

fn open_for_cleanup(parent: &OwnedFd, name: &OsStr) -> Result<OwnedFd> {
    let handle = fs::openat2(
        parent,
        name,
        DIRECTORY | OFlags::PATH,
        Mode::empty(),
        WITHIN,
    )?;
    let stat = fs::fstat(&handle)?;
    let access = Mode::RUSR | Mode::WUSR | Mode::XUSR;
    let mode = Mode::from_raw_mode(stat.st_mode);
    if stat.st_uid == rustix::process::geteuid().as_raw() && !mode.contains(access) {
        let descriptors = open_dir(Path::new("/proc/self/fd"))?;
        let descriptor = handle.as_raw_fd().to_string();
        let linked = fs::statat(&descriptors, descriptor.as_str(), AtFlags::empty())?;
        if linked.st_dev != stat.st_dev || linked.st_ino != stat.st_ino {
            return Err(Errno::STALE);
        }
        fs::chmodat(
            &descriptors,
            descriptor.as_str(),
            mode | access,
            AtFlags::empty(),
        )?;
    }
    fs::openat(&handle, c".", DIRECTORY, Mode::empty())
}

pub(super) fn unlink(parent: &OwnedFd, name: &OsStr, flags: AtFlags) -> Result<()> {
    match fs::unlinkat(parent, name, flags) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(e) => Err(e),
    }
}
