//! A bounded snapshot of the generated directory of a retired, funded writer.

use fast_gate_queue::lanes::{Snapshot, Source};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, StatxFlags};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::num::NonZeroU64;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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
    started: (i64, u32),
}

struct FileData {
    bytes: Vec<u8>,
    executable: bool,
}

impl Capture {
    pub(super) fn generated(
        root: &Path,
        logical: &Path,
        limit: NonZeroU64,
        started: SystemTime,
    ) -> io::Result<Self> {
        let root = fs::openat2(fs::CWD, root, DIR, Mode::empty(), NO_LINKS)?;
        let directory = fs::openat2(&root, logical, DIR, Mode::empty(), WITHIN)?;
        let started = started
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let seconds = i64::try_from(started.as_secs()).map_err(io::Error::other)?;
        let mut capture = Self {
            files: Vec::new(),
            remaining: limit.get(),
            entries: 1_000_000,
            started: (seconds, started.subsec_nanos()),
        };
        capture.directory(directory, logical, 0)?;
        Ok(capture)
    }

    pub(super) fn snapshot(&self) -> fast_gate_diag::Result<Snapshot<'_>> {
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
        self.fresh(&fd, path)?;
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
                if !unchanged(&stat, &read) {
                    return Err(at(&path, "the file changed before capture"));
                }
                if read.st_nlink != 1 {
                    return Err(at(&path, "a generated file must have exactly one link"));
                }
                self.fresh(&fd, &path)?;
                self.capture_file(File::from(fd), path, &read)
            }
            _ => Err(io::Error::other(
                "only directories and regular files can enter the generated view",
            )),
        }
    }

    fn fresh(&self, fd: impl AsFd, path: &Path) -> io::Result<()> {
        let times = StatxFlags::BTIME | StatxFlags::CTIME;
        let stat =
            fs::statx(fd, c"", AtFlags::EMPTY_PATH, times).map_err(|error| at(path, error))?;
        if stat.stx_mask & times.bits() != times.bits() {
            return Err(at(path, "the inode's creation time could not be proved"));
        }
        if (stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec) < self.started
            || (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec) < self.started
        {
            return Err(at(path, "the inode predates the producer"));
        }
        Ok(())
    }

    fn capture_file(&mut self, mut file: File, path: PathBuf, before: &Stat) -> io::Result<()> {
        let len = u64::try_from(before.st_size).map_err(io::Error::other)?;
        self.remaining = self
            .remaining
            .checked_sub(len)
            .ok_or_else(|| io::Error::other("the generated snapshot exceeds its funded limit"))?;
        let mut bytes = Vec::new();
        (&mut file)
            .take(len.saturating_add(1))
            .read_to_end(&mut bytes)?;
        let after = fs::fstat(&file)?;
        if bytes.len() as u64 != len || !unchanged(before, &after) {
            return Err(at(&path, "the file changed during capture"));
        }
        self.files.push((
            path,
            FileData {
                bytes,
                executable: before.st_mode & 0o111 != 0,
            },
        ));
        Ok(())
    }
}

fn unchanged(before: &Stat, after: &Stat) -> bool {
    (
        before.st_dev,
        before.st_ino,
        before.st_size,
        before.st_mode,
        before.st_nlink,
        before.st_ctime,
        before.st_ctime_nsec,
        before.st_mtime,
        before.st_mtime_nsec,
    ) == (
        after.st_dev,
        after.st_ino,
        after.st_size,
        after.st_mode,
        after.st_nlink,
        after.st_ctime,
        after.st_ctime_nsec,
        after.st_mtime,
        after.st_mtime_nsec,
    )
}

fn at(path: &Path, why: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("{}: {why}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_refuses_an_inode_created_before_the_producer() {
        let root = tempfile::tempdir().unwrap();
        let foreign = root.path().join("old");
        std::fs::write(&foreign, "foreign").unwrap();
        let started = SystemTime::now();
        // tmpfs inode timestamps can use the kernel's coarse wall clock.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let stage = root.path().join("studio");
        std::fs::create_dir(&stage).unwrap();
        std::fs::rename(foreign, stage.join("planted")).unwrap();
        let error = Capture::generated(
            root.path(),
            Path::new("studio"),
            NonZeroU64::new(1024).unwrap(),
            started,
        )
        .err()
        .expect("the foreign inode is refused");
        assert!(error.to_string().contains("studio/planted"), "{error}");
        assert!(
            error.to_string().contains("predates the producer"),
            "{error}"
        );
    }
}
