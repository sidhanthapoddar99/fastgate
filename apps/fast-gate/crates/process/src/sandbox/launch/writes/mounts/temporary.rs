//! The reader may bind its own charged temporary files at /tmp.

use super::super::{Root, open_dir};
use rustix::fd::OwnedFd;
use rustix::fs::{self, StatVfsMountFlags};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct Temporary;

impl Temporary {
    pub(super) fn claim(path: &Path, roots: &mut [Root]) -> io::Result<OwnedFd> {
        let control = std::env::var_os("FG_TEMP_CONTROL")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("the reader has no charged temporary directory"))?;
        if path != control.join("data") {
            return Err(io::Error::other(
                "the reader's temporary directory is outside its charge",
            ));
        }
        let fd = open_dir(path)?;
        let stat = fs::fstat(&fd)?;
        if fs::fstatfs(&fd)?.f_type != 0x0102_1994
            || fs::fstatvfs(&fd)?
                .f_flag
                .contains(StatVfsMountFlags::RDONLY)
            || stat.st_uid != rustix::process::geteuid().as_raw()
            || stat.st_mode & 0o7777 != 0o700
        {
            return Err(io::Error::other(
                "the reader needs a private writable tmpfs directory",
            ));
        }
        let root = roots
            .iter_mut()
            .find(|root| matches!(root, Root::Directory(directory) if directory == path))
            .ok_or_else(|| io::Error::other("the reader has no writable temporary grant"))?;
        *root = Root::Directory("/tmp".into());
        Ok(fd)
    }
}
