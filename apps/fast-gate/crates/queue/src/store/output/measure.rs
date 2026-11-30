//! One bounded allocated-block sample of an owned output root.

use crate::bounded_io;
use crate::lanes::RootIdentity;
use rustix::fd::AsFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

const SAMPLE_LIMIT: Duration = Duration::from_millis(500);
const MAX_DEPTH: usize = 128;
const MAX_ENTRIES: usize = 1_000_000;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const CONFINED: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_MAGICLINKS)
    .union(ResolveFlags::NO_XDEV);

/// For an over-budget result, the returned lower bound is enough. A usable result counts the
/// whole tree. Neither branch follows a symlink or opens a regular file for reading.
pub(super) fn allocated(path: &Path, identity: RootIdentity, cap: u64) -> io::Result<u64> {
    allocated_with_provider(path, identity, cap, None)
}

pub(super) fn allocated_with_provider(
    path: &Path,
    identity: RootIdentity,
    cap: u64,
    provider: Option<(std::path::PathBuf, RootIdentity)>,
) -> io::Result<u64> {
    let path = path.to_owned();
    let end = Instant::now() + bounded_io::remaining(SAMPLE_LIMIT);
    bounded_io::within(Some(end), || {
        bounded_io::with_deadline(move || {
            let root = fs::openat2(
                fs::CWD,
                &path,
                DIRECTORY,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            )?;
            if RootIdentity::durable(&root)? != identity {
                return Err(io::Error::other("the output root changed identity"));
            }
            let mut scan = Scan {
                end,
                cap,
                bytes: 0,
                remaining: MAX_ENTRIES,
                inodes: BTreeSet::new(),
                provider,
            };
            scan.visit(root, 0, &mut path.clone())?;
            Ok(scan.bytes)
        })
    })
}

struct Scan {
    end: Instant,
    cap: u64,
    bytes: u64,
    remaining: usize,
    inodes: BTreeSet<u64>,
    provider: Option<(std::path::PathBuf, RootIdentity)>,
}

impl Scan {
    fn account(&mut self, stat: &fs::Stat) -> io::Result<()> {
        self.remaining = self.remaining.checked_sub(1).ok_or_else(|| {
            io::Error::other("the output tree exceeds the measurement entry limit")
        })?;
        if Instant::now() >= self.end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "output measurement elapsed",
            ));
        }
        if self.inodes.insert(stat.st_ino) {
            let blocks = u64::try_from(stat.st_blocks).map_err(io::Error::other)?;
            self.bytes = self.bytes.saturating_add(blocks.saturating_mul(512));
        }
        Ok(())
    }

    fn visit(
        &mut self,
        directory: impl AsFd,
        depth: usize,
        path: &mut std::path::PathBuf,
    ) -> io::Result<()> {
        if depth > MAX_DEPTH {
            return Err(io::Error::other(
                "the output tree exceeds the measurement depth limit",
            ));
        }
        self.account(&fs::fstat(&directory)?)?;
        for entry in Dir::read_from(directory.as_fd())? {
            if self.bytes > self.cap {
                break;
            }
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b"..") {
                continue;
            }
            use std::os::unix::ffi::OsStrExt;
            path.push(std::ffi::OsStr::from_bytes(name.to_bytes()));
            if let Some((candidate, identity)) = &self.provider
                && path == candidate
            {
                let known = fs::openat2(
                    &directory,
                    name,
                    DIRECTORY,
                    Mode::empty(),
                    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
                )?;
                if RootIdentity::read(known)? != *identity {
                    return Err(io::Error::other(
                        "the shared output provider changed identity",
                    ));
                }
                path.pop();
                continue;
            }
            let node = fs::openat2(
                &directory,
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                CONFINED,
            )?;
            let stat = fs::fstat(&node)?;
            if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
                // Reopen the exact O_PATH directory, without re-resolving its name.
                let child = fs::openat(&node, c".", DIRECTORY, Mode::empty())?;
                self.visit(child, depth + 1, path)?;
            } else {
                self.account(&stat)?;
            }
            path.pop();
        }
        Ok(())
    }
}
