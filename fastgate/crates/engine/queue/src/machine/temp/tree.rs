//! Descriptor-relative reads of claimed files. None crosses a mount or follows a symlink.
//! Measurement makes no changes to the producer's files.

use fastgate_base::fs::tree::{DIRECTORY, WITHIN};
pub(super) use fastgate_base::fs::tree::{clear, unlink};
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode};
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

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
    pub incomplete: bool,
}

impl Sample {
    pub(super) fn walk(&mut self, directory: &OwnedFd, limit: u64) {
        let Ok(entries) = Dir::read_from(directory) else {
            self.incomplete = true;
            return;
        };
        for item in entries {
            let Ok(item) = item else {
                self.incomplete = true;
                break;
            };
            let name = item.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            let name = OsStr::from_bytes(name.to_bytes());
            self.account(directory, name, limit);
            if self.bytes > limit {
                break;
            }
        }
    }

    fn account(&mut self, directory: &OwnedFd, name: &OsStr, limit: u64) {
        let stat = match fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return,
            Err(_) => {
                self.incomplete = true;
                return;
            }
        };
        let blocks = u64::try_from(stat.st_blocks).unwrap_or(0);
        self.bytes = self.bytes.saturating_add(blocks.saturating_mul(512));
        if self.bytes <= limit && FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            match subdir(directory, name) {
                Ok(sub) => self.walk(&sub, limit),
                Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => {}
                Err(_) => self.incomplete = true,
            }
        }
    }
}
