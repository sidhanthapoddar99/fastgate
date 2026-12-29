//! A compiler borrows space until the last descriptor inherited by rustc closes.
//! The catalogue lock covers accounting only. No claimant waits for a save.

mod pressure;
mod save;
#[cfg(test)]
mod tests;

use super::{Cache, Entry, Identity, disk, sum, tree};
use crate::machine::cgroup;
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::kernel_files;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(super) use pressure::Saver;
pub(super) const CONTROL: u64 = 64 << 10;

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct Pool {
    budget: u64,
    grant: u64,
    initial: u64,
    wake: String,
    clock: u64,
    slots: BTreeMap<PathBuf, Slot>,
    notes: Vec<String>,
    #[serde(default)]
    demand: pressure::Demand,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Slot {
    source: PathBuf,
    identity: Identity,
    stamp: u64,
    estimate: u64,
    #[serde(default)]
    output: bool,
    #[serde(default)]
    program: bool,
    #[serde(default)]
    package: String,
    bytes: u64,
    pending: u64,
}

/// The language stages a durable copy outside the lock. Its last step is
/// allowed only if the same generation is still idle.
pub type Publish = Box<dyn FnOnce() -> io::Result<()>>;
pub type Stage = fn(&Path, &Path, &std::sync::atomic::AtomicU64) -> io::Result<Publish>;

pub type Pack = fn(&Path, &Path) -> io::Result<()>;

impl Cache {
    pub fn packages(&mut self, stage: Stage, pack: Pack) -> io::Result<()> {
        let _lock = lock(parent(&self.dir)?)?;
        let (bucket, mut entry) = self.pinned_claim()?;
        let saver = Saver::start(bucket, &self.boot, self.store.root(), stage, pack)?;
        let pool = entry.packages.get_or_insert_with(Pool::default);
        pool.budget = self.budget;
        pool.grant = self.grant;
        pool.initial = self.retained;
        pool.wake.clone_from(&saver.address);
        pool.notes.clear();
        pool.demand = pressure::Demand::default();
        // The checkout pin and lease retirement prove that no earlier writer survives.
        for (key, slot) in &mut pool.slots {
            if slot.pending > 0 {
                slot.bytes = measured(bucket, key)?;
                slot.pending = 0;
            }
        }
        disk::save(bucket, &entry)?;
        self.saver = Some(saver);
        Ok(())
    }

    pub fn saved_bytes(&self) -> u64 {
        self.saver.as_ref().map_or(0, Saver::bytes)
    }

    pub fn placement_notes(&self) -> Vec<String> {
        let bucket = self.dir.parent().expect("cache bucket");
        disk::entry(bucket, &self.boot)
            .ok()
            .and_then(|entry| entry.packages)
            .map_or_else(Vec::new, |pool| pool.notes)
    }
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("missing cache parent"))
}

pub(super) fn lock(bucket: &Path) -> io::Result<FileLock> {
    let dir = tree::catalog_dir(parent(bucket)?)?;
    FileLock::exclusive(dir.into())
}

fn valid(key: &Path) -> bool {
    key.components().count() == 2
        && key
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn pin(bucket: &Path, key: &Path) -> io::Result<File> {
    if !valid(key) {
        return Err(io::Error::other("invalid package key"));
    }
    let path = bucket.join(disk::PAYLOAD).join(key).with_extension("pin");
    flock::open_private_lock(&path, "invalid compiler pin")
}

fn measured(bucket: &Path, key: &Path) -> io::Result<u64> {
    if !valid(key) {
        return Err(io::Error::other("invalid package key"));
    }
    let bucket = tree::Bucket::open(bucket)?;
    let path = Path::new(disk::PAYLOAD).join(key);
    match tree::open_at(&bucket.dir, &path, tree::DIRECTORY) {
        Ok(dir) => tree::allocated(&dir, &mut Default::default()),
        Err(rustix::io::Errno::NOENT) => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// Release growth only after every compiler of this name has exited. A
/// library and its tests can have the same name and different sessions.
pub(super) fn reap(bucket: &Path, entry: &mut Entry) -> io::Result<bool> {
    let Some(pool) = &mut entry.packages else {
        return Ok(false);
    };
    let mut changed = false;
    for (key, slot) in &mut pool.slots {
        if slot.pending == 0 {
            continue;
        }
        let Ok(_idle) = FileLock::try_exclusive(pin(bucket, key)?) else {
            continue;
        };
        let actual = measured(bucket, key)?;
        let reserved = sum(slot.bytes, slot.pending)?;
        if actual > reserved {
            pool.notes.push(format!(
                "{} exceeded its RAM reservation by {} bytes",
                key.display(),
                actual - reserved
            ));
        }
        entry.retained = sum(entry.retained.saturating_sub(slot.bytes), actual)?;
        entry.growth = entry.growth.saturating_sub(slot.pending);
        slot.pending = 0;
        slot.bytes = actual;
        if actual > 0 {
            slot.estimate = actual;
        }
        changed = true;
    }
    Ok(changed)
}

#[derive(Default)]
struct Usage {
    used: u64,
    pending: u64,
}

fn usage(bucket: &Path, boot: &str) -> io::Result<(Usage, Entry)> {
    let mut mine = None;
    let mut usage = Usage::default();
    for item in parent(bucket)?.read_dir()? {
        let path = item?.path();
        let mut entry = disk::entry(&path, boot)?;
        if reap(&path, &mut entry)? {
            disk::save(&path, &entry)?;
        }
        let retained = entry.idle.unwrap_or(entry.retained);
        usage.used = sum(usage.used, sum(retained, entry.growth)?)?;
        usage.pending = sum(usage.pending, entry.growth)?;
        if path == bucket {
            mine = Some(entry);
        }
    }
    Ok((usage, mine.ok_or(rustix::io::Errno::NOENT)?))
}

fn room(entry: &Entry, pool: &Pool, usage: Usage, growth: u64) -> io::Result<bool> {
    let local = entry.retained.saturating_sub(pool.initial);
    let request = sum(entry.growth, growth)?;
    if sum(local, request)? > pool.grant {
        return Err(io::Error::other("the build grant has no spare memory"));
    }
    let slice = entry
        .slice
        .as_ref()
        .ok_or_else(|| io::Error::other("missing slice"))?;
    let left = cgroup::memory(slice)
        .map_err(|d| io::Error::other(d.cause))?
        .ok_or_else(|| io::Error::other("missing memory limit"))?
        .room();
    let info = fs::read_to_string("/proc/meminfo")?;
    let free = kernel_files::meminfo(&info, "MemAvailable").unwrap_or(0);
    if request > left || sum(usage.pending, growth)? > free {
        return Err(io::Error::other(
            "too little free memory for compiler notes",
        ));
    }
    if growth > pool.budget {
        return Err(io::Error::other("the package exceeds ram.budget"));
    }
    Ok(sum(usage.used, growth)? <= pool.budget)
}

/// The caller keeps the returned descriptor through exec. A refused request
/// leaves the original compiler arguments unchanged.
pub fn reserve(path: &Path, source: &Path, last: u64) -> io::Result<File> {
    let package = std::env::var("CARGO_PKG_NAME")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
    borrow(path, source, last, Kind::Notes(package))
}

pub fn reserve_output(path: &Path, package: &Path, last: u64, program: bool) -> io::Result<File> {
    borrow(path, package, last, Kind::Output { program })
}

enum Kind {
    Notes(String),
    Output { program: bool },
}

fn borrow(path: &Path, source: &Path, last: u64, kind: Kind) -> io::Result<File> {
    let payload = parent(parent(path)?)?;
    let bucket = parent(payload)?;
    let key = path.strip_prefix(payload).map_err(io::Error::other)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    let _lock = lock(bucket)?;
    let (usage, mut entry) = usage(bucket, boot)?;
    let pool = entry
        .packages
        .as_ref()
        .ok_or_else(|| io::Error::other("no RAM claim"))?;
    let size = pool
        .slots
        .get(key)
        .filter(|s| s.pending > 0 || s.bytes > 0)
        .map_or(last, |s| s.estimate);
    let mut growth = sum(size, size.div_ceil(2))?;
    if matches!(kind, Kind::Output { .. }) {
        growth = sum(growth, last)?;
    }
    let free = disk::free_tmpfs(bucket)?;
    let allowed = if size == 0 {
        Err(io::Error::other("no measured incremental session"))
    } else if sum(usage.pending, growth)? > free {
        Err(io::Error::other("insufficient free tmpfs space"))
    } else {
        room(&entry, pool, usage, growth)
    };
    let pool = entry.packages.as_mut().expect("verified pool");
    if let Err(why) = allowed.and_then(|fits| pool.track(key, growth, fits)) {
        pool.notes.push(format!(
            "{} on SSD: {why}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ));
        disk::save(bucket, &entry)?;
        return Err(why);
    }
    let held = pin(bucket, key)?;
    held.try_lock_shared()?;
    rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty())?;
    pool.claim(key, source, size, growth, kind)?;
    entry.growth = sum(entry.growth, growth)?;
    disk::save(bucket, &entry)?;
    Ok(held)
}

impl Pool {
    fn pending(&self) -> io::Result<u64> {
        self.slots
            .values()
            .try_fold(0, |n, slot| sum(n, slot.pending))
    }

    fn track(&mut self, key: &Path, growth: u64, fits: bool) -> io::Result<()> {
        if !fits || self.demand.active() {
            // A temporary copy for packing is not another compiler.
            let reserved = self.pending()?;
            if let Some(peak) =
                self.demand
                    .record(key, reserved, growth, fits, self.grant.min(self.budget))
            {
                pressure::wake(&self.wake, peak);
            }
        }
        if fits {
            Ok(())
        } else {
            Err(io::Error::other("ram.budget is full"))
        }
    }

    fn claim(
        &mut self,
        key: &Path,
        source: &Path,
        size: u64,
        growth: u64,
        kind: Kind,
    ) -> io::Result<()> {
        let output = matches!(kind, Kind::Output { .. });
        let (package, program) = match kind {
            Kind::Notes(name) => (name, false),
            Kind::Output { program } => (
                source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                program,
            ),
        };
        let identity = Identity::of(&source.symlink_metadata()?);
        let slot = self.slots.entry(key.to_owned()).or_insert_with(|| Slot {
            source: source.to_owned(),
            identity,
            bytes: 0,
            pending: 0,
            stamp: 0,
            estimate: size,
            output,
            package,
            program,
        });
        if slot.identity != identity || slot.source != source || slot.output != output {
            return Err(io::Error::other("the disk seed was replaced"));
        }
        self.clock = sum(self.clock, 1)?.max(fastgate_base::time::now_ms());
        slot.stamp = self.clock;
        slot.program = program;
        slot.estimate = size;
        slot.pending = sum(slot.pending, growth)?;
        Ok(())
    }
}

/// Only links recorded for this precise package can take part in lane repair.
pub fn owned(ram: &Path, source: &Path) -> bool {
    let check = || -> io::Result<bool> {
        let payload = parent(parent(ram)?)?;
        let key = ram.strip_prefix(payload).map_err(io::Error::other)?;
        let boot = crate::store::boot_id().map_err(|e| io::Error::other(e.cause))?;
        let entry = disk::entry(parent(payload)?, boot)?;
        let identity = Identity::of(&source.symlink_metadata()?);
        let slot = entry.packages.as_ref().and_then(|p| p.slots.get(key));
        Ok(payload.ends_with(disk::PAYLOAD)
            && valid(key)
            && slot.is_some_and(|s| s.output && s.source == source && s.identity == identity))
    };
    check().unwrap_or(false)
}

/// The lane lock is held and the SSD unit is complete.
pub fn released(ram: &Path) -> io::Result<()> {
    let payload = parent(parent(ram)?)?;
    let bucket = parent(payload)?;
    let key = ram.strip_prefix(payload).map_err(io::Error::other)?;
    let boot = crate::store::boot_id().map_err(|e| io::Error::other(e.cause))?;
    let _lock = lock(bucket)?;
    let mut entry = disk::entry(bucket, boot)?;
    reap(bucket, &mut entry)?;
    let slot = entry
        .packages
        .as_mut()
        .and_then(|p| p.slots.get_mut(key))
        .filter(|s| s.output && s.pending == 0)
        .ok_or(rustix::io::Errno::STALE)?;
    let _idle = FileLock::try_exclusive(pin(bucket, key)?)?;
    save::remove(bucket, entry.payload, key)?;
    entry.retained = entry.retained.saturating_sub(slot.bytes);
    entry.idle = entry.idle.map(|n| n.saturating_sub(slot.bytes));
    slot.bytes = 0;
    disk::save(bucket, &entry)
}

impl crate::Lease {
    /// Another run may still be testing after Cargo has released the build lock.
    /// It keeps the checkout pin. A reader borrows only the package it needs.
    pub fn finished_notes(&self) -> Option<PathBuf> {
        let (checkout, identity) =
            super::resolve_checkout(&self.record().ticket.who.worktree).ok()?;
        let key = fastgate_store::ProjectId::from_git_common_dir(&checkout).folder_name();
        let bucket = disk::path(&self.store).join(key);
        let entry = disk::entry(&bucket, crate::store::boot_id().ok()?).ok()?;
        (entry.checkout_identity == identity
            && entry.checkout == checkout
            && entry.packages.is_some())
        .then(|| bucket.join(disk::PAYLOAD))
    }
}

/// The save path needs the exclusive side before dropping any session.
pub fn reader(path: &Path, source: &Path) -> io::Result<File> {
    let payload = parent(parent(path)?)?;
    let bucket = parent(payload)?;
    let key = path.strip_prefix(payload).map_err(io::Error::other)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    let _lock = lock(bucket)?;
    let entry = disk::entry(bucket, boot)?;
    let identity = Identity::of(&source.symlink_metadata()?);
    entry
        .packages
        .as_ref()
        .and_then(|p| p.slots.get(key))
        .filter(|s| !s.output && s.identity == identity && s.source == source)
        .ok_or(rustix::io::Errno::STALE)?;
    let held = pin(bucket, key)?;
    held.try_lock_shared()?;
    rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty())?;
    Ok(held)
}

/// The absence of a user manager makes a restart equivalent to a crash.
pub(super) fn arm(enabled: bool) {
    let root = disk::account();
    if !matches!(disk::exists(&root), Ok(true)) {
        return;
    }
    let Ok(boot) = crate::store::boot_id() else {
        return;
    };
    let needed = enabled && save::dirty(&root, boot).unwrap_or(true);
    let _ = fastgate_exec::isolation::systemd::cache_save::set(needed);
}

pub fn shutdown(stage: Stage) -> io::Result<u64> {
    let root = disk::account();
    if !disk::exists(&root)? {
        return Ok(0);
    }
    let boot = crate::store::boot_id().map_err(|e| io::Error::other(e.cause))?;
    save::shutdown(&root, boot, stage)
}

/// Report a recovery separately from a request denied before compilation.
pub fn retry(path: &Path) -> io::Result<()> {
    let bucket = parent(parent(parent(path)?)?)?;
    let _lock = lock(bucket)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    let mut entry = disk::entry(bucket, boot)?;
    let pool = entry.packages.as_mut().ok_or(rustix::io::Errno::STALE)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    pool.notes.push(format!(
        "{name} retried on SSD: no space left on the RAM disk"
    ));
    disk::save(bucket, &entry)
}
