//! A bounded snapshot of the generated directory of a retired, funded writer.

use fast_gate_queue::lanes::{Snapshot, Source};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::num::NonZeroU64;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
const WITHIN: ResolveFlags = NO_LINKS
    .union(ResolveFlags::BENEATH)
    .union(ResolveFlags::NO_XDEV);

pub(super) struct Capture {
    files: Vec<(PathBuf, FileData)>,
    remaining: u64,
    entries: usize,
}

struct FileData {
    bytes: Vec<u8>,
    executable: bool,
}

impl Capture {
    pub(super) fn generated(root: &Path, logical: &Path, limit: NonZeroU64) -> io::Result<Self> {
        let root = fs::openat2(fs::CWD, root, DIR, Mode::empty(), NO_LINKS)?;
        let directory = fs::openat2(&root, logical, DIR, Mode::empty(), WITHIN)?;
        let mut capture = Self {
            files: Vec::new(),
            remaining: limit.get(),
            entries: 1_000_000,
        };
        capture.directory(directory, logical, 0)?;
        Ok(capture)
    }

    pub(super) fn snapshot(&self) -> rustix::io::Result<Snapshot<'_>> {
        Snapshot::new(self.files.iter().map(|(name, file)| {
            (
                name.clone(),
                Source::File {
                    bytes: &file.bytes,
                    executable: file.executable,
                },
            )
        }))
    }

    fn directory(&mut self, fd: OwnedFd, path: &Path, depth: usize) -> io::Result<()> {
        if depth > 128 {
            return Err(io::Error::other("the generated tree is too deeply nested"));
        }
        let before = self.files.len();
        for entry in Dir::read_from(&fd)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            if matches!(name, b".env" | b".cswap" | b".git") || name.starts_with(b".env.") {
                return Err(io::Error::other(
                    "a private file cannot enter shared generation",
                ));
            }
            self.entries = self
                .entries
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("the generated tree has too many entries"))?;
            let name = OsStr::from_bytes(name);
            self.entry(&fd, name, path.join(name), depth)?;
        }
        if self.files.len() == before {
            return Err(io::Error::other(
                "a generated directory has no files to publish",
            ));
        }
        Ok(())
    }

    fn entry(
        &mut self,
        dir: impl AsFd,
        name: &OsStr,
        path: PathBuf,
        depth: usize,
    ) -> io::Result<()> {
        let node = fs::openat2(
            &dir,
            name,
            OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            WITHIN,
        )?;
        let stat = fs::fstat(&node)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                let fd = fs::openat(&node, c".", DIR, Mode::empty())?;
                self.directory(fd, &path, depth + 1)
            }
            FileType::RegularFile => {
                let fd = fs::openat2(
                    &dir,
                    name,
                    OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                    WITHIN,
                )?;
                let read = fs::fstat(&fd)?;
                if (stat.st_dev, stat.st_ino, stat.st_size)
                    != (read.st_dev, read.st_ino, read.st_size)
                {
                    return Err(io::Error::other("a generated file changed while captured"));
                }
                self.capture_file(
                    File::from(fd),
                    path,
                    u64::try_from(read.st_size).map_err(io::Error::other)?,
                    read.st_mode & 0o111 != 0,
                )
            }
            _ => Err(io::Error::other(
                "only directories and regular files can enter the generated view",
            )),
        }
    }

    fn capture_file(
        &mut self,
        file: File,
        path: PathBuf,
        len: u64,
        executable: bool,
    ) -> io::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(len)
            .ok_or_else(|| io::Error::other("the generated snapshot exceeds its funded limit"))?;
        let mut bytes = Vec::new();
        file.take(len.saturating_add(1)).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(io::Error::other(
                "a generated file changed length while captured",
            ));
        }
        self.files.push((path, FileData { bytes, executable }));
        Ok(())
    }
}
