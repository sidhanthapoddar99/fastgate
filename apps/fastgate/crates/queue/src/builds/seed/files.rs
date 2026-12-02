use super::super::tree::open_at;
use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{
    self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, Timespec, Timestamps,
};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(super) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const DIR_MODE: Mode = Mode::RUSR.union(Mode::WUSR).union(Mode::XUSR);
const WRITE: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::CLOEXEC);

pub(super) struct Budget {
    deadline: Instant,
    copied: u64,
}

impl Budget {
    pub fn new(deadline: Instant) -> Self {
        Self {
            deadline,
            copied: 0,
        }
    }

    pub fn check(&self) -> io::Result<()> {
        if Instant::now() >= self.deadline {
            return Err(Errno::TIMEDOUT.into());
        }
        Ok(())
    }

    fn charge(&mut self, bytes: u64) -> io::Result<()> {
        self.check()?;
        let total = self.copied.saturating_add(bytes);
        if total > 512 * 1024 * 1024 {
            return Err(Errno::FBIG.into());
        }
        self.copied = total;
        Ok(())
    }
}

pub(super) fn open_root(path: &Path, create: bool) -> io::Result<OwnedFd> {
    let open = |path: &Path| {
        fs::openat2(
            fs::CWD,
            path,
            DIRECTORY,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
    };
    let fd = match open(path) {
        Err(Errno::NOENT) if create => {
            let parent = open(path.parent().ok_or(Errno::INVAL)?)?;
            make_dir(&parent, path.file_name().ok_or(Errno::INVAL)?)?
        }
        result => result?,
    };
    let fs_type = fs::fstatfs(&fd)?.f_type;
    // Cargo cannot provide the same lock guarantee on every network filesystem.
    if !matches!(fs_type, 0xef53 | 0x0102_1994 | 0x9123_683e | 0x5846_5342) {
        return Err(Errno::OPNOTSUPP.into());
    }
    Ok(fd)
}

pub(super) fn child_dir(parent: &OwnedFd, name: &str) -> io::Result<OwnedFd> {
    make_dir(parent, OsStr::new(name))
}

fn make_dir(parent: &OwnedFd, name: &OsStr) -> io::Result<OwnedFd> {
    match fs::mkdirat(parent, name, DIR_MODE) {
        Ok(()) | Err(Errno::EXIST) => Ok(open_at(parent, Path::new(name), DIRECTORY)?),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn staging(parent: &OwnedFd) -> io::Result<tempfile::TempDir> {
    let path = PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()));
    tempfile::Builder::new()
        .prefix(".fastgate-seed-")
        .tempdir_in(path)
}

pub(super) fn directories(folder: &OwnedFd) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let bytes = entry.file_name().to_bytes();
        if matches!(bytes, b"." | b"..") {
            continue;
        }
        if names.len() == 4096 {
            return Err(Errno::FBIG.into());
        }
        names.push(
            std::str::from_utf8(bytes)
                .map_err(io::Error::other)?
                .to_owned(),
        );
    }
    Ok(names)
}

pub(super) fn regular(folder: &OwnedFd, name: &OsStr) -> io::Result<(File, Stat)> {
    let file = File::from(open_at(folder, Path::new(name), READ)?);
    let stat = fs::fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(Errno::INVAL.into());
    }
    Ok((file, stat))
}

pub(super) fn read(folder: &OwnedFd, name: &str, limit: u64) -> io::Result<Vec<u8>> {
    let (file, stat) = regular(folder, OsStr::new(name))?;
    let mut bytes = Vec::new();
    if stat.st_size as u64 > limit {
        return Err(Errno::FBIG.into());
    }
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != stat.st_size as u64 {
        return Err(Errno::STALE.into());
    }
    Ok(bytes)
}

pub(super) fn link(
    src: &OwnedFd,
    dst: &OwnedFd,
    name: &OsStr,
    expected: &Stat,
) -> io::Result<bool> {
    match fs::linkat(src, name, dst, name, AtFlags::empty()) {
        Ok(()) => {}
        Err(Errno::XDEV | Errno::OPNOTSUPP | Errno::PERM | Errno::MLINK) => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    let linked = fs::statat(dst, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if (linked.st_dev, linked.st_ino) != (expected.st_dev, expected.st_ino) {
        return Err(Errno::STALE.into());
    }
    Ok(true)
}

pub(super) fn write(
    dst: &OwnedFd,
    name: &OsStr,
    mut reader: impl Read,
    size: u64,
    stat: &Stat,
    budget: &mut Budget,
) -> io::Result<()> {
    budget.charge(size)?;
    let mode = Mode::from_raw_mode(stat.st_mode) & (DIR_MODE | Mode::RGRP | Mode::ROTH);
    let file = File::from(fs::openat(dst, name, WRITE, mode)?);
    let mut output = io::BufWriter::new(&file);
    if io::copy(&mut reader, &mut output)? != size {
        return Err(Errno::STALE.into());
    }
    output.flush()?;
    fs::fchmod(&file, mode)?;
    fs::futimens(
        &file,
        &Timestamps {
            last_access: Timespec {
                tv_sec: stat.st_atime,
                tv_nsec: stat.st_atime_nsec as _,
            },
            last_modification: Timespec {
                tv_sec: stat.st_mtime,
                tv_nsec: stat.st_mtime_nsec as _,
            },
        },
    )?;
    Ok(())
}
