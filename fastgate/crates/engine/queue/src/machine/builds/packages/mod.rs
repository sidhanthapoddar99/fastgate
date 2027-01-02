//! A compiler borrows space until the last descriptor inherited by rustc closes.
//! The catalogue lock covers accounting only. No claimant waits for a save.

mod claim;
mod detach;
pub mod policy;
mod pressure;
pub(super) mod save;
#[cfg(test)]
mod tests;

use super::{Cache, Entry, Identity, PlacementSummary, disk, journal, sum, tree};
use crate::machine::cgroup;
use fastgate_base::env::RAM_WRITER_ENV;
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::kernel_files;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

pub(super) use pressure::Saver;
pub(super) const CONTROL: u64 = 64 << 10;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
enum UnitPlacement {
    Ram,
    Disk(String),
}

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
    units: BTreeMap<PathBuf, UnitPlacement>,
    #[serde(default)]
    demand: pressure::Demand,
    #[serde(default, rename = "trial")]
    #[cfg_attr(not(any(test, feature = "test-queue")), serde(skip))]
    policy: policy::Policy,
    #[serde(default)]
    admitted: u64,
    #[serde(default)]
    spilled: u64,
    /// The bytes that this run's compilers wrote, by the check whose Cargo call started them.
    #[serde(default)]
    written: BTreeMap<String, u64>,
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
    #[serde(default, skip_serializing_if = "is_zero")]
    work_us: u64,
    /// The check whose Cargo call started the compilers that are pending, and when the first of
    /// them asked for its room.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    writer: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    since_ms: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// The language stages a durable copy outside the lock. Its last step is
/// allowed only if the same generation is still idle.
pub type Publish = Box<dyn FnOnce() -> io::Result<()>>;
pub type Stage = fn(&Path, &Path, &std::sync::atomic::AtomicU64) -> io::Result<Publish>;

impl Cache {
    pub fn packages(&mut self, stage: Stage) -> io::Result<()> {
        let _lock = lock(parent(&self.dir)?)?;
        let (bucket, mut entry) = self.pinned_claim()?;
        let policy = policy::settings()?;
        let saver = Saver::start(bucket, &self.boot, self.store.root(), stage)?;
        let pool = entry.packages.get_or_insert_with(Pool::default);
        pool.budget = self.budget;
        pool.grant = self.grant;
        pool.initial = self.retained;
        pool.wake.clone_from(&saver.address);
        pool.notes.clear();
        pool.units.clear();
        pool.policy = policy;
        pool.admitted = 0;
        pool.spilled = 0;
        pool.written.clear();
        pool.demand = pressure::Demand::default();
        // The checkout pin and lease retirement prove that no earlier writer survives.
        for (key, slot) in &mut pool.slots {
            if slot.pending > 0 {
                slot.bytes = measured(bucket, key, 0)?.0;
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

    pub fn placement_report(&self) -> (Vec<String>, u64, u64) {
        let summary = self.placement_summary();
        (summary.notes, summary.admitted, summary.spilled)
    }

    pub fn placement_summary(&self) -> PlacementSummary {
        let bucket = self.dir.parent().expect("cache bucket");
        disk::entry(bucket, &self.boot)
            .ok()
            .and_then(|entry| entry.packages)
            .map(|pool| {
                let (units, units_in_ram, disk_reasons) = summarize_units(&pool.units);
                let all = pool.slots.values().all(|slot| slot.pending == 0);
                PlacementSummary {
                    notes: pool.notes,
                    admitted: pool.admitted,
                    spilled: pool
                        .spilled
                        .saturating_add(self.saver.as_ref().map_or(0, Saver::spilled)),
                    units,
                    units_in_ram,
                    disk_reasons,
                    written: all.then_some(pool.written),
                }
            })
            .unwrap_or_default()
    }
}

fn summarize_units(
    units: &BTreeMap<PathBuf, UnitPlacement>,
) -> (usize, usize, Vec<(String, usize)>) {
    let mut in_ram = 0;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for placement in units.values() {
        match placement {
            UnitPlacement::Ram => in_ram += 1,
            UnitPlacement::Disk(reason) => {
                *counts.entry(reason.as_str()).or_insert(0) += 1;
            }
        }
    }
    let mut reasons: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(why, n)| (why.to_owned(), n))
        .collect();
    reasons.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (units.len(), in_ram, reasons)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("missing cache parent"))
}

pub(super) fn lock(bucket: &Path) -> io::Result<FileLock> {
    disk::exclusive_catalogue(parent(bucket)?)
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

/// The size of one package's folder, and of the files in it that were written since `since_ms`.
fn measured(bucket: &Path, key: &Path, since_ms: u64) -> io::Result<(u64, u64)> {
    if !valid(key) {
        return Err(io::Error::other("invalid package key"));
    }
    let bucket = tree::Bucket::open(bucket)?;
    let path = Path::new(disk::PAYLOAD).join(key);
    match tree::open_at(&bucket.dir, &path, tree::DIRECTORY) {
        Ok(dir) => {
            let mut walked = tree::Walked::since(since_ms);
            Ok((tree::allocated(&dir, &mut walked)?, walked.fresh))
        }
        Err(rustix::io::Errno::NOENT) => Ok((0, 0)),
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
        // A folder that was empty before is all new, also where a copy kept an older time.
        let since = if slot.bytes == 0 { 0 } else { slot.since_ms };
        let (actual, written) = measured(bucket, key, since)?;
        let of_check = pool.written.entry(std::mem::take(&mut slot.writer));
        let of_check = of_check.or_default();
        *of_check = of_check.saturating_add(written);
        if slot.output && slot.bytes == 0 {
            pool.admitted = pool.admitted.saturating_add(actual);
        }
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

impl Entry {
    /// Only the increase above the opening size can charge this writer's cgroup.
    pub(super) fn charged(&self) -> u64 {
        let initial = self
            .packages
            .as_ref()
            .map(|pool| pool.initial)
            .or_else(|| self.recipe.as_ref().map(|slot| slot.initial))
            .unwrap_or(self.retained);
        self.retained
            .saturating_sub(initial)
            .saturating_add(self.growth)
    }
}

#[derive(Default)]
struct Usage {
    recipes: Vec<(super::Registration, u64, u64)>,
    retiring: u64,
    idle: Vec<(PathBuf, Entry)>,
    outputs: u64,
    headroom: u64,
    used: u64,
    pending: u64,
}

fn usage(bucket: &Path, boot: &str) -> io::Result<(Usage, Entry)> {
    let mut mine = None;
    let mut usage = Usage::default();
    for item in parent(bucket)?.read_dir()? {
        let path = item?.path();
        if journal::pending(&path) {
            let bytes = if let Some(bytes) = journal::retiring(&path, boot) {
                usage.retiring = sum(usage.retiring, bytes)?;
                bytes
            } else {
                disk::quarantined(&path)?
            };
            usage.used = sum(usage.used, bytes)?;
            continue;
        }
        let mut entry = disk::entry(&path, boot)?;
        if reap(&path, &mut entry)? {
            disk::save(&path, &entry)?;
        }
        if let Some(p) = &entry.packages {
            usage.headroom = usage.headroom.saturating_add(p.headroom());
            // Only idle outputs can move to disk to cover a shortage.
            if entry.idle.is_some() {
                for slot in p.slots.values().filter(|s| s.output) {
                    usage.outputs = usage.outputs.saturating_add(slot.bytes);
                }
            }
        }
        if let (Some(recipe), Some(owner)) = (&entry.recipe, &entry.owner) {
            usage
                .recipes
                .push((owner.clone(), entry.charged(), recipe.grant));
        }
        let retained = entry.idle.unwrap_or(entry.retained);
        usage.used = sum(usage.used, sum(retained, entry.growth)?)?;
        usage.pending = sum(usage.pending, entry.growth)?;
        if path == bucket {
            mine = Some(entry);
        } else if entry.growth == 0 && entry.idle.is_some_and(|n| n > 0) && entry.packages.is_some()
        {
            usage.idle.push((path, entry));
        }
    }
    Ok((usage, mine.ok_or(rustix::io::Errno::NOENT)?))
}

fn room(entry: &Entry, pool: &Pool, usage: &Usage, growth: u64) -> io::Result<bool> {
    let mut grant = pool.grant;
    let mut charged = sum(entry.charged(), growth)?;
    for (owner, bytes, spare) in &usage.recipes {
        if Some(owner) == entry.owner.as_ref() {
            grant = grant.min(*spare);
            charged = sum(charged, *bytes)?;
        }
    }
    let request = sum(entry.growth, growth)?;
    if charged > grant {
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
    Ok(sum(usage.live(), growth)? <= pool.budget)
}

/// The caller keeps the returned descriptor through exec. A refused request
/// leaves the original compiler arguments unchanged.
pub fn reserve(path: &Path, source: &Path, last: u64) -> io::Result<File> {
    borrow(path, source, last, Kind::Notes(package(path)), &writer())
}

/// The same for a unit of which the disk has no session. `other` is what another build of its crate
/// took, 0 where none is known.
pub fn reserve_new(path: &Path, source: &Path, other: u64) -> io::Result<File> {
    borrow(path, source, other, Kind::New(package(path)), &writer())
}

/// The package that Cargo compiles.
fn package(path: &Path) -> String {
    std::env::var("CARGO_PKG_NAME")
        .ok()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
}

pub fn reserve_output(path: &Path, package: &Path, last: u64, program: bool) -> io::Result<File> {
    borrow(
        path,
        package,
        last,
        Kind::Output {
            program,
            notes: None,
        },
        &writer(),
    )
}

/// A compiler already holding its notes may borrow room for a single linked file.
/// Cargo removes an old archive before starting rustc. Its measured compiler
/// session includes the object files and provides a conservative first estimate.
pub fn reserve_link(
    path: &Path,
    package: &Path,
    notes: &Path,
    last: u64,
    program: bool,
) -> io::Result<(File, u64)> {
    let key = notes
        .strip_prefix(parent(parent(path)?)?)
        .map_err(io::Error::other)?;
    reservation(
        path,
        package,
        last,
        Kind::Output {
            program,
            notes: Some(key.into()),
        },
        &writer(),
    )
}

/// The check whose Cargo call started this compiler.
fn writer() -> String {
    std::env::var(RAM_WRITER_ENV).unwrap_or_default()
}

enum Kind {
    Notes(String),
    /// Notes that the disk has no session for.
    New(String),
    Output {
        program: bool,
        notes: Option<PathBuf>,
    },
}

fn borrow(path: &Path, source: &Path, last: u64, kind: Kind, writer: &str) -> io::Result<File> {
    reservation(path, source, last, kind, writer).map(|(pin, _)| pin)
}

fn reservation(
    path: &Path,
    source: &Path,
    last: u64,
    kind: Kind,
    writer: &str,
) -> io::Result<(File, u64)> {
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
    let size = pool.expected(key, last, &kind, path.is_dir());
    let mut growth = sum(size, size.div_ceil(2))?;
    let output = matches!(kind, Kind::Output { .. });
    if matches!(kind, Kind::Output { notes: None, .. }) {
        growth = sum(growth, last)?;
    }
    let allowed = usage.admit(bucket, &entry, pool, size, growth, &kind);
    let pool = entry.packages.as_mut().expect("verified pool");
    if let Kind::Notes(package) | Kind::New(package) = &kind {
        pool.demand.touched.insert(package.clone());
    }
    let jobs = match allowed.and_then(|jobs| {
        pool.track(key, growth, jobs.is_some(), output)?;
        Ok(jobs.unwrap_or_default())
    }) {
        Ok(jobs) => jobs,
        Err(why) => {
            if !output {
                pool.units
                    .insert(key.to_owned(), UnitPlacement::Disk(why.to_string()));
            }
            pool.notes.push(format!(
                "{} on SSD: {why}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
            disk::save(bucket, &entry)?;
            return Err(why);
        }
    };
    let held = pin(bucket, key)?;
    held.try_lock_shared()?;
    rustix::io::fcntl_setfd(&held, rustix::io::FdFlags::empty())?;
    if let Err(why) = pool.claim(key, source, size, growth, kind, writer) {
        if !output {
            pool.units
                .insert(key.to_owned(), UnitPlacement::Disk(why.to_string()));
            pool.notes.push(format!(
                "{} on SSD: {why}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ));
            let _ = disk::save(bucket, &entry);
        }
        return Err(why);
    }
    if !output {
        pool.units.insert(key.to_owned(), UnitPlacement::Ram);
    }
    entry.growth = sum(entry.growth, growth)?;
    detach::publish(bucket, &entry, jobs)?;
    Ok((held, growth))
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
pub fn released(ram: &Path, written: u64) -> io::Result<()> {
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
    if let Some(pool) = &mut entry.packages {
        pool.spilled = pool.spilled.saturating_add(written);
    }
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
pub(super) fn arm() {
    let root = disk::account();
    if !matches!(disk::exists(&root), Ok(true)) {
        return;
    }
    let Ok(boot) = crate::store::boot_id() else {
        return;
    };
    let needed = needs_saver(&root, boot);
    let _ = fastgate_exec::isolation::systemd::cache_save::set(needed);
}

fn needs_saver(root: &Path, boot: &str) -> bool {
    save::dirty(root, boot).unwrap_or(true)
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
    record_ssd(path, "retried on SSD", "no space left on the RAM disk")
}

/// Record a crate build that reserved RAM notes but fell back to disk before starting the compiler.
pub fn fallback(path: &Path, why: &str) -> io::Result<()> {
    record_ssd(path, "on SSD", why)
}

fn record_ssd(path: &Path, verb: &str, why: &str) -> io::Result<()> {
    let payload = parent(parent(path)?)?;
    let bucket = parent(payload)?;
    let key = path.strip_prefix(payload).map_err(io::Error::other)?;
    let _lock = lock(bucket)?;
    let boot = crate::store::boot_id().map_err(|d| io::Error::other(d.cause))?;
    let mut entry = disk::entry(bucket, boot)?;
    let pool = entry.packages.as_mut().ok_or(rustix::io::Errno::STALE)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    pool.units
        .insert(key.to_owned(), UnitPlacement::Disk(why.to_owned()));
    pool.notes.push(format!("{name} {verb}: {why}"));
    disk::save(bucket, &entry)
}
