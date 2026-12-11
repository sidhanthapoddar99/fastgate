//! A bounded cache estimate for diagnostics. Admission reads the actual charges.

use super::field;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use std::io;

const MARGIN: u64 = 16 << 20;
const MAX_DIRECTORIES: usize = 128;

pub(super) fn credit(root: &OwnedFd) -> io::Result<u64> {
    let stats = field(root, "memory.stat")?.ok_or_else(unknown)?;
    let value = |name| kernel_files::keyed(&stats, name).ok_or_else(unknown);
    let mapped_and_special = value("shmem")?
        .saturating_add(value("file_mapped")?)
        .saturating_add(value("unevictable")?);
    let clean = value("inactive_file")?
        .min(value("file")?.saturating_sub(mapped_and_special))
        .saturating_sub(value("file_dirty")?.saturating_add(value("file_writeback")?));
    let mut remaining = MAX_DIRECTORIES;
    let protection = protected_tree(root, &mut remaining)?;
    Ok(clean.saturating_sub(protection).saturating_sub(MARGIN) / 2)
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
