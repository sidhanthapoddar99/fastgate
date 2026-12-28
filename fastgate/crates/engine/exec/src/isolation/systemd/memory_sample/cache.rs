//! Only unprotected inactive files that need no writeback can make room under a limit.

use super::field;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use std::io;

const MAX_DIRECTORIES: usize = 128;

pub(super) fn credit(root: &OwnedFd, stats: &str, used: u64) -> io::Result<u64> {
    let value = |name| kernel_files::keyed(stats, name).ok_or_else(unknown);
    let file = value("file")?;
    let shmem = value("shmem")?;
    let inactive = value("inactive_file")?;
    if inactive == 0 || inactive > file || file > used {
        return Ok(0);
    }
    // The mapped pages could all be inactive. Active pages cannot replace them.
    let special = shmem
        .saturating_add(value("active_file")?)
        .saturating_add(value("file_mapped")?)
        .saturating_add(value("unevictable")?);
    let clean = kernel_files::clean_inactive(stats, file.saturating_sub(special))
        .ok_or_else(unknown)?
        .min(used.saturating_sub(value("anon")?.saturating_add(shmem)));
    if clean == 0 {
        return Ok(0);
    }
    let mut remaining = MAX_DIRECTORIES;
    Ok(clean.saturating_sub(protected_tree(root, &mut remaining)?))
}

fn protected_tree(dir: &OwnedFd, remaining: &mut usize) -> io::Result<u64> {
    *remaining = remaining.checked_sub(1).ok_or_else(unknown)?;
    let read = |name| -> io::Result<u64> {
        field(dir, name)?
            .and_then(|text| kernel_files::limit(&text).flatten())
            .ok_or_else(unknown)
    };
    // Adding every descendant's protection may overstate effective protection. That only reduces
    // the estimate, including when the parent apportions its protection among descendants.
    let mut protected = read("memory.min")?.max(read("memory.low")?);
    let scan = fs::openat(
        dir,
        ".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    for entry in Dir::new(scan)? {
        let entry = entry?;
        if entry.file_type() != FileType::Directory
            || matches!(entry.file_name().to_bytes(), b"." | b"..")
        {
            continue;
        }
        let child = fs::openat2(
            dir,
            entry.file_name(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
        )?;
        protected = protected.saturating_add(protected_tree(&child, remaining)?);
    }
    Ok(protected)
}

fn unknown() -> io::Error {
    io::Error::other("the file cache or descendant protection cannot be estimated")
}
