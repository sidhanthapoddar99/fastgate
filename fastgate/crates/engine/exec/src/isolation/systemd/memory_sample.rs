//! Read a cgroup's working memory from one pinned directory. Each read runs inside the caller's
//! bounded read, which gives it its deadline.

use super::cgroup::unlinked;
use crate::isolation::types::MemoryReading;
use fastgate_base::bounded_io;
use fastgate_base::kernel_files;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Mode, OFlags, ResolveFlags};
use std::io;
use std::path::Path;

mod cache;

pub fn read(path: &Path) -> io::Result<Option<MemoryReading>> {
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

pub fn read_at(dir: &OwnedFd) -> io::Result<Option<MemoryReading>> {
    steady(dir, |max| {
        let before = current(dir)?;
        field(dir, "memory.stat")?
            .ok_or_else(|| io::Error::other("missing memory.stat beside finite memory.max"))?;
        Ok(MemoryReading {
            max,
            used: before.max(current(dir)?),
        })
    })
}

/// What `sample` reads while the group keeps one memory.max, or `None` without a limit. A run's
/// limit can go up while a command inside it reads, so a limit that moved is read once more.
fn steady<T>(dir: &OwnedFd, sample: impl Fn(u64) -> io::Result<T>) -> io::Result<Option<T>> {
    for _ in 0..2 {
        let Some(max) = maximum(dir)? else {
            return Ok(None);
        };
        let read = sample(max)?;
        if unlinked(dir)? {
            return Err(io::Error::other("the cgroup ended during sampling"));
        }
        if maximum(dir)? == Some(max) {
            return Ok(Some(read));
        }
    }
    Err(io::Error::other(
        "the cgroup's memory.max kept changing during sampling",
    ))
}

/// As [`steady`], for the group of an enclosing grant, which always has a limit.
fn enclosing<T>(dir: &OwnedFd, sample: impl Fn(u64) -> io::Result<T>) -> io::Result<T> {
    steady(dir, sample)?.ok_or_else(|| io::Error::other("the enclosing memory limit is missing"))
}

pub fn estimate(path: &Path) -> io::Result<Option<(MemoryReading, u64)>> {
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

pub fn capacity(
    parent: &OwnedFd,
    grant: u64,
    children: &[(OwnedFd, u64, usize)],
) -> io::Result<u64> {
    enclosing(parent, |limit| {
        let before = current(parent)?;
        let growth = children
            .iter()
            .filter_map(|(child, grant, levels)| {
                let dir = rustix::io::fcntl_dupfd_cloexec(child, 0).ok()?;
                super::membership::under(dir, parent, *levels)
                    .ok()?
                    .then_some(())?;
                current(child).ok().map(|used| used.saturating_sub(*grant))
            })
            .fold(0_u64, u64::saturating_add);
        Ok(room_for_allocations(
            limit.min(grant),
            before.max(current(parent)?),
            growth,
        ))
    })
}

fn room_for_allocations(cap: u64, total: u64, excess_over_grants: u64) -> u64 {
    // The caller subtracts all durable grants separately. A child's charge can change
    // between any two reads. Keep the full parent charge and only add child samples
    // when they increase a durable debit.
    cap.saturating_sub(total).saturating_sub(excess_over_grants)
}

pub fn upper_bound(
    parent: &OwnedFd,
    grant: u64,
    caller: Option<&Path>,
    supervisor_scope: Option<&Path>,
) -> io::Result<u64> {
    enclosing(parent, |limit| {
        // Both are parts of the enclosing workload. Either may be the caller's own scope.
        // Take the larger attribution to avoid counting the same scope twice.
        let own = caller
            .map_or(0, |scope| owned_charge(parent, scope))
            .max(supervisor_scope.map_or(0, |scope| owned_charge(parent, scope)));
        Ok(limit.min(grant).saturating_sub(own))
    })
}

fn owned_charge(parent: &OwnedFd, relative: &Path) -> u64 {
    let read = || {
        if relative
            .extension()
            .is_none_or(|extension| extension != "scope")
        {
            return None;
        }
        let scope = fs::openat2(
            parent,
            relative,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::BENEATH | ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS,
        )
        .ok()?;
        let stats = field(&scope, "memory.stat").ok()??;
        // The owning slice has swap disabled. These counters exclude reclaimable file
        // cache. Unknown attribution cannot reduce the upper bound for a refusal.
        Some(
            kernel_files::keyed(&stats, "anon")?
                .saturating_add(kernel_files::keyed(&stats, "shmem")?),
        )
    };
    read().unwrap_or(0)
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
        .map(|text| {
            kernel_files::limit(&text).ok_or_else(|| io::Error::other("invalid memory.max"))
        })
        .transpose()
        .map(Option::flatten)
}

fn current(dir: &OwnedFd) -> io::Result<u64> {
    field(dir, "memory.current")?
        .and_then(|text| kernel_files::count(&text))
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
    fn equal_interleaved_child_samples_cannot_buy_room_for_a_second_grant() {
        // Both child readings are 200. The child held 100 when both parent readings
        // returned 300. A 200-byte grant remains charged in the ledger throughout.
        assert_eq!(room_for_allocations(400, 300, 0), 100);
        assert_eq!(room_for_allocations(400, 300, 25), 75);
    }

    #[test]
    fn an_idle_siblings_full_grant_still_occupies_the_hard_room() {
        let grant = 200;
        let room = room_for_allocations(400, 100, 0).saturating_sub(grant);
        assert_eq!(room, 100);
    }

    #[test]
    fn a_moving_siblings_usage_cannot_reduce_the_upper_bound() {
        let dir = tempfile::tempdir().unwrap();
        let group = dir.path();
        std::fs::write(group.join("memory.max"), "400").unwrap();
        let caller = Path::new("parent.scope");
        let sibling = group.join("sibling.slice");
        std::fs::create_dir(group.join(caller)).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(
            group.join(caller).join("memory.stat"),
            "anon 50\nshmem 10\ninactive_file 200\n",
        )
        .unwrap();
        let pin = open(group).unwrap();
        for used in [200, 10] {
            std::fs::write(group.join("memory.current"), (used + 60).to_string()).unwrap();
            std::fs::write(sibling.join("memory.current"), used.to_string()).unwrap();
            assert_eq!(
                upper_bound(&pin, 400, Some(caller), Some(caller)).unwrap(),
                340
            );
        }
    }

    /// The limit of a run goes up while a command inside it looks at what is left.
    #[test]
    fn a_limit_that_goes_up_during_a_sample_is_read_once_more() {
        let dir = tempfile::tempdir().unwrap();
        let limit = dir.path().join("memory.max");
        let set = |max: u64| std::fs::write(&limit, max.to_string()).unwrap();
        let pin = open(dir.path()).unwrap();
        set(400);
        let raised = steady(&pin, |max| {
            set(800);
            Ok(max)
        });
        assert_eq!(raised.unwrap(), Some(800));
        let moving = steady(&pin, |max| {
            set(max + 1);
            Ok(max)
        });
        assert!(moving.is_err());
    }
}
