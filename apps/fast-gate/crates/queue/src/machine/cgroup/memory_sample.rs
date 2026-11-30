//! Read a cgroup's working memory from one pinned directory.

use super::{CgroupMemory, parse};
use crate::bounded_io;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::io;
use std::path::Path;

mod cache;

pub(super) fn read(path: &Path) -> io::Result<Option<CgroupMemory>> {
    let dir = match open(path) {
        Ok(dir) => dir,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let sample = read_at(&dir)?;
    if identity(&dir)? != identity(&open(path)?)? {
        return Err(io::Error::other("the cgroup changed during sampling"));
    }
    Ok(sample)
}

pub(super) fn read_at(dir: &OwnedFd) -> io::Result<Option<CgroupMemory>> {
    let Some(max) = maximum(dir)? else {
        return Ok(None);
    };
    let before = current(dir)?;
    field(dir, "memory.stat")?
        .ok_or_else(|| io::Error::other("missing memory.stat beside finite memory.max"))?;
    let after = current(dir)?;
    if maximum(dir)? != Some(max) || fs::fstat(dir)?.st_nlink == 0 {
        return Err(io::Error::other(
            "the cgroup or its memory.max changed during sampling",
        ));
    }

    Ok(Some(CgroupMemory {
        max,
        used: before.max(after),
    }))
}

pub(super) fn estimate(path: &Path) -> io::Result<Option<(CgroupMemory, u64)>> {
    let dir = open(path)?;
    let Some(memory) = read_at(&dir)? else {
        return Ok(None);
    };
    // This estimate can guide sizing and diagnostics. Only the kernel can prove reclaim
    // happened, so the hard reading above keeps mapped, pinned and all other charge.
    let credit = cache::credit(&dir).unwrap_or(0);
    if identity(&dir)? != identity(&open(path)?)? {
        return Err(io::Error::other(
            "the cgroup changed before estimating clean cache",
        ));
    }
    Ok(Some((memory, credit.min(memory.used))))
}

pub(super) fn capacity(
    parent: &OwnedFd,
    grant: u64,
    children: &[(OwnedFd, u64, usize)],
) -> io::Result<u64> {
    let limit = maximum(parent)?
        .ok_or_else(|| io::Error::other("the enclosing memory limit is missing"))?;
    let child_sizes = |children: &[(OwnedFd, u64, usize)]| {
        children
            .iter()
            .map(|(child, cap, levels)| {
                let dir = rustix::io::fcntl_dupfd_cloexec(child, 0).ok()?;
                super::membership::under(dir, parent, *levels)
                    .ok()?
                    .then_some(())?;
                current(child).ok().map(|used| used.min(*cap))
            })
            .collect::<Vec<_>>()
    };
    let earlier = child_sizes(children);
    let before = current(parent)?;
    let later = child_sizes(children);
    let after = current(parent)?;
    if maximum(parent)? != Some(limit) || fs::fstat(parent)?.st_nlink == 0 {
        return Err(io::Error::other(
            "the enclosing memory limit changed while sampling",
        ));
    }
    Ok(room_for_allocations(
        limit.min(grant),
        before,
        after,
        &earlier,
        &later,
    ))
}

fn room_for_allocations(
    cap: u64,
    before: u64,
    after: u64,
    earlier: &[Option<u64>],
    later: &[Option<u64>],
) -> u64 {
    // A stable child charge already lives inside its recorded grant. Moving or unknown charges
    // stay in the parent's observed use, with the full child commitment still counted separately.
    let represented = if before == after {
        earlier
            .iter()
            .zip(later)
            .filter_map(|(old, new)| (old == new).then_some(*old).flatten())
            .fold(0_u64, u64::saturating_add)
    } else {
        0
    };
    cap.saturating_sub(before.max(after).saturating_sub(represented))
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

pub(super) fn current(dir: &OwnedFd) -> io::Result<u64> {
    field(dir, "memory.current")?
        .and_then(|text| parse::count(&text))
        .ok_or_else(|| {
            io::Error::other("missing or invalid memory.current beside finite memory.max")
        })
}

fn field(dir: &OwnedFd, name: &str) -> io::Result<Option<String>> {
    match bounded_io::text_at(dir, Path::new(name)) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_stable_child_usage_inside_its_commitment_once() {
        assert_eq!(
            room_for_allocations(400, 120, 120, &[Some(20)], &[Some(20)]),
            300
        );
        assert_eq!(
            room_for_allocations(400, 118, 120, &[Some(18)], &[Some(20)]),
            280
        );
        assert_eq!(
            room_for_allocations(400, 120, 120, &[Some(20)], &[None]),
            280
        );
    }
}
