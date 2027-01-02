//! Reclaim unpinned RAM while admission still owns the decision to grant a waiting run.

use super::{Entry, Freed, Stage, State, Store, disk, packages, state};
use crate::machine::cgroup;
use fastgate_base::{bounded_io, io_pool::IoPool, kernel_files};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Instant;

pub mod alarm;

struct Idle {
    path: PathBuf,
    entry: Entry,
    bytes: u64,
}

/// Only an estimate for sizing the offer. Never issue a grant against these bytes.
/// A busy catalogue, a pinned payload or an unproven retirement gives no credit.
pub(crate) fn idle_bytes(store: &Store) -> u64 {
    let root = disk::path(store);
    if !disk::exists(&root).unwrap_or(false) {
        return 0;
    }
    let store = store.clone();
    bounded_io::cache_before(super::cache_cutoff(), move || {
        let _lock = disk::lock_catalogue(&root)?;
        let boot = crate::store::boot_id().map_err(|_| io::Error::other("missing boot id"))?;
        let mut bytes = 0u64;
        for item in root.read_dir()? {
            super::check_deadline()?;
            let path = item?.path();
            if let Ok(entry) = disk::entry(&path, boot)
                && let Ok(_pin) = disk::pin(&path)
                && super::writer_retired(&store, &entry)
            {
                bytes = bytes.saturating_add(entry.idle.unwrap_or(entry.retained));
            }
        }
        Ok(bytes)
    })
    .unwrap_or(0)
}

pub(crate) fn idle_for_admission(
    store: &Store,
    needed: u64,
    limit: Option<&Path>,
    stage: Option<Stage>,
    running: &mut Weak<()>,
) -> bool {
    // After a timeout this waiter's previous publication can still be
    // finishing. Let admission remeasure before choosing another tree.
    if running.strong_count() != 0 {
        return false;
    }
    let active = Arc::new(());
    *running = Arc::downgrade(&active);
    let store = store.clone();
    let limit = limit.map(Path::to_owned);
    // A compiler save can outlast a small-file read. Bound the wait
    // without interrupting a publication or tying up the cache readers.
    static SAVERS: IoPool = IoPool::new("fastgate-ram-reclaim");
    let end = Instant::now() + bounded_io::remaining(super::SETTLE);
    SAVERS
        .run_unless(end, &fastgate_base::stop::asked, move || {
            let _active = active;
            reclaim(&store, needed, limit.as_deref(), stage, end)
        })
        .unwrap_or(false)
}

fn reclaim(
    store: &Store,
    needed: u64,
    limit: Option<&Path>,
    stage: Option<Stage>,
    end: Instant,
) -> io::Result<bool> {
    let mut next = u64::MAX;
    let idle = candidates(store, u64::MAX, &mut next, |entry| {
        limit
            .zip(entry.slice.as_ref())
            .is_none_or(|(dir, writer)| writer.starts_with(dir))
    })?;
    // Even a partial release helps while the queue waits for a
    // live run to finish. Admission always remeasures before granting.
    let reclaimed = evict(idle, needed, limit, stage, end)?;
    if reclaimed {
        let _ = alarm::after_clear(store, None);
    }
    Ok(reclaimed)
}

/// Release idle checkouts used at or before the cutoff. The whole checkout
/// stays in place if a compiler is still using any of its packages.
pub fn clear_idle(store: &Store, cutoff: u64, stage: Stage) -> io::Result<u64> {
    clear_usage(store, cutoff, stage).map(|freed| freed.total())
}

pub fn clear_usage(store: &Store, cutoff: u64, stage: Stage) -> io::Result<Freed> {
    clear(store, cutoff, stage, None)
}

/// A home setting its own budget to zero cannot turn off another home's cache.
pub fn clear_home(store: &Store, home: &Path, stage: Stage) -> io::Result<u64> {
    clear(store, u64::MAX, stage, Some(home)).map(|freed| freed.total())
}

fn clear(store: &Store, cutoff: u64, stage: Stage, home: Option<&Path>) -> io::Result<Freed> {
    let mut next = u64::MAX;
    let freed = clear_before(store, cutoff, stage, &mut next, home)?;
    alarm::after_clear(store, home)?;
    Ok(freed)
}

fn clear_before(
    store: &Store,
    cutoff: u64,
    stage: Stage,
    next: &mut u64,
    home: Option<&Path>,
) -> io::Result<Freed> {
    let mut freed = Freed::default();
    let mut failure = None;
    let idle = candidates(store, cutoff, next, |entry| {
        home.is_none() || entry.home.as_deref() == home
    })?;
    for cache in idle {
        match cache.remove(Some(stage), None) {
            Ok(()) => {
                let part = if cache.entry.recipe.is_some() {
                    &mut freed.recipes
                } else {
                    &mut freed.rust
                };
                *part = part.saturating_add(cache.bytes);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                *next = (*next).min(cache.entry.used_at)
            }
            Err(e) => failure = Some(e),
        }
    }
    failure.map_or(Ok(freed), Err)
}

fn candidates(
    store: &Store,
    cutoff: u64,
    next: &mut u64,
    include: impl Fn(&Entry) -> bool,
) -> io::Result<Vec<Idle>> {
    let root = disk::path(store);
    if !disk::exists(&root)? {
        return Ok(Vec::new());
    }
    let _catalogue = disk::exclusive_catalogue(&root)?;
    let boot = crate::store::boot_id().map_err(|e| io::Error::other(e.cause))?;
    let mut idle = Vec::new();
    for item in root.read_dir()? {
        super::check_deadline()?;
        let path = item?.path();
        if let Ok(entry) = disk::entry(&path, boot)
            && include(&entry)
            && let Some(cache) = candidate(store, &path, entry, cutoff, next)
        {
            idle.push(cache);
        }
    }
    idle.sort_by(|a, b| (a.entry.used_at, &a.path).cmp(&(b.entry.used_at, &b.path)));
    Ok(idle)
}

fn evict(
    idle: Vec<Idle>,
    needed: u64,
    limit: Option<&Path>,
    stage: Option<Stage>,
    end: Instant,
) -> io::Result<bool> {
    let mut before = limit.and_then(|dir| charged(dir, needed));
    if limit.is_some() && before.is_none_or(|(_, shmem)| shmem < needed) {
        return Ok(false);
    }
    let mut recovered = 0u64;
    for cache in idle {
        if Instant::now() >= end || fastgate_base::stop::asked() {
            break;
        }
        if cache.remove(stage, Some(end)).is_err() {
            continue;
        }
        let mut freed = cache.bytes;
        if let Some(dir) = limit {
            // The last writer may have inherited pages charged to a different slice.
            let after = charged(dir, needed);
            let Some(((old, shared), (new, left))) = before.zip(after) else {
                return Ok(true);
            };
            if new >= old || left >= shared {
                return Ok(true);
            }
            freed = freed.min(old - new).min(shared - left);
            before = after;
        }
        recovered = recovered.saturating_add(freed);
        if recovered >= needed {
            break;
        }
    }
    Ok(recovered > 0)
}

/// If the missing breakdown alone could cover the shortage, let admission
/// read again. It might be newly cached files rather than a need to evict.
fn charged(dir: &Path, needed: u64) -> Option<(u64, u64)> {
    let (current, stats) = cgroup::current_and_stats(dir)?;
    let of = |name| kernel_files::keyed(&stats, name);
    let accounted = of("anon")?
        .saturating_add(of("file")?)
        .saturating_add(of("kernel")?);
    if current.saturating_sub(accounted) >= needed {
        return None;
    }
    Some((current, of("shmem")?))
}

fn candidate(
    store: &Store,
    path: &Path,
    mut entry: Entry,
    cutoff: u64,
    next: &mut u64,
) -> Option<Idle> {
    if entry.used_at > cutoff {
        *next = (*next).min(entry.used_at);
        return None;
    }
    let State::Idle(bytes) = state(store, path, &mut entry, true).ok()? else {
        *next = (*next).min(entry.used_at);
        return None;
    };
    if bytes == 0 && entry.packages.is_none() && entry.recipe.is_none() {
        return None;
    }
    Some(Idle {
        path: path.to_path_buf(),
        entry,
        bytes,
    })
}

impl Idle {
    fn remove(&self, stage: Option<Stage>, end: Option<Instant>) -> io::Result<()> {
        let path = &self.path;
        let catalogue = packages::lock(path)?;
        let pin = disk::pin(path)?;
        let mut entry = disk::entry(path, &self.entry.boot)?;
        if entry.used_at != self.entry.used_at
            || entry.payload != self.entry.payload
            || entry.owner != self.entry.owner
            || entry.home != self.entry.home
        {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if packages::reap(path, &mut entry)? {
            disk::save(path, &entry)?;
        }
        let mut removal = disk::prepare(path, &entry, pin)?;
        let mut catalogue = catalogue;
        if let Some(pool) = &entry.packages {
            if !pool.readers_gone(path) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if !pool.discardable() {
                drop(catalogue);
                packages::save::before_removal(path, entry, stage, &removal, end)?;
                catalogue = packages::lock(path)?;
                let current = disk::entry(path, &self.entry.boot)?;
                if !current
                    .packages
                    .is_some_and(|p| p.discardable() && p.readers_gone(path))
                {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
            }
        }
        removal.detach()?;
        drop(catalogue);
        removal.finish_detached()
    }
}
