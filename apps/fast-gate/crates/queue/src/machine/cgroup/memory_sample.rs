//! Read a cgroup's working memory from one pinned directory.

use super::{CgroupMemory, parse};
use crate::bounded_io;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::io;
use std::path::Path;

pub(super) fn read(path: &Path) -> io::Result<Option<CgroupMemory>> {
    let dir = match open(path) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(max) = maximum(&dir)? else {
        return Ok(None);
    };
    let before = current(&dir)?;
    let stats = field(&dir, "memory.stat")?
        .ok_or_else(|| io::Error::other("missing memory.stat beside finite memory.max"))?;
    let after = current(&dir)?;
    let protection = protected(&dir, "memory.min")?.max(protected(&dir, "memory.low")?);
    if maximum(&dir)? != Some(max) || identity(&dir)? != identity(&open(path)?)? {
        return Err(io::Error::other(
            "the cgroup or its memory.max changed during sampling",
        ));
    }

    let raw = before.max(after);
    let cache = clean_inactive(&stats).unwrap_or(0);
    let credit = cache.min(raw.saturating_sub(protection));
    Ok(Some(CgroupMemory {
        max,
        used: raw - credit,
    }))
}

fn clean_inactive(stats: &str) -> Option<u64> {
    let inactive = parse::keyed(stats, "inactive_file")?;
    let file = parse::keyed(stats, "file")?;
    let shmem = parse::keyed(stats, "shmem")?;
    let dirty = parse::keyed(stats, "file_dirty")?;
    let writeback = parse::keyed(stats, "file_writeback")?;
    Some(
        inactive
            .min(file.saturating_sub(shmem))
            .saturating_sub(dirty.saturating_add(writeback)),
    )
}

fn open(path: &Path) -> rustix::io::Result<OwnedFd> {
    fs::openat2(
        fs::CWD,
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

fn identity(dir: &OwnedFd) -> io::Result<(u64, u64)> {
    let info = fs::fstat(dir)?;
    Ok((info.st_dev, info.st_ino))
}

fn maximum(dir: &OwnedFd) -> io::Result<Option<u64>> {
    field(dir, "memory.max")?
        .map(|text| parse::limit(&text).ok_or_else(|| io::Error::other("invalid memory.max")))
        .transpose()
        .map(Option::flatten)
}

fn current(dir: &OwnedFd) -> io::Result<u64> {
    field(dir, "memory.current")?
        .and_then(|text| parse::count(&text))
        .ok_or_else(|| {
            io::Error::other("missing or invalid memory.current beside finite memory.max")
        })
}

fn protected(dir: &OwnedFd, name: &str) -> io::Result<u64> {
    Ok(field(dir, name)?
        .and_then(|text| parse::limit(&text).flatten())
        .unwrap_or(u64::MAX))
}

fn field(dir: &OwnedFd, name: &str) -> io::Result<Option<String>> {
    match bounded_io::text_at(dir, Path::new(name)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
