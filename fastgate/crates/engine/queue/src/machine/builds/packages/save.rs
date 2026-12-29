//! The run owns one sleeping saver. Compilers signal pressure without waiting for a reply.
//! Stage with no catalogue lock. A writer that returns meanwhile invalidates the copy.

use super::trial::{Outputs, Trial};
use super::{Identity, Slot, Stage, disk, lock, parent, pin, tree, valid};
use fastgate_base::fs::flock::FileLock;
use rustix::fs::AtFlags;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) struct Work<'a> {
    pub(super) bucket: &'a Path,
    pub(super) boot: &'a str,
    pub(super) written: &'a AtomicU64,
    pub(super) spilled: &'a AtomicU64,
    pub(super) trial: Option<Trial>,
    pub(super) stop: &'a AtomicBool,
    pub(super) stage: Stage,
    pub(super) pack: super::Pack,
}

impl Work<'_> {
    pub(super) fn reclaim(
        &self,
        mut need: (u64, u64),
        mut extend: impl FnMut() -> (u64, u64),
    ) -> io::Result<()> {
        let jobs = candidates(parent(self.bucket)?, self.boot)?;
        let batches = match self.trial {
            Some(trial) => idle_trees(&jobs, trial.outputs),
            None => order(&jobs),
        };
        for batch in batches {
            let notes = !batch.units[0].slot.output;
            if need.0 == 0 || (notes && need.1 == 0) {
                need = extend();
                if need.0 == 0 || (notes && need.1 == 0) {
                    break;
                }
            }
            for job in batch.units {
                if self.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let freed = self.free(job, batch.action).unwrap_or_default();
                need.0 = need.0.saturating_sub(freed);
                if notes {
                    need.1 = need.1.saturating_sub(freed);
                }
            }
        }
        Ok(())
    }

    fn free(&self, job: &Job, action: Action) -> io::Result<u64> {
        if matches!(action, Action::Pack) {
            return job.pack(self.bucket, self.boot, self.pack);
        }
        let before = self.written.load(Ordering::Relaxed);
        job.save(self.boot, self.stage, self.written)?;
        if job.slot.output {
            self.spilled.fetch_add(
                self.written.load(Ordering::Relaxed).saturating_sub(before),
                Ordering::Relaxed,
            );
        }
        Ok(job.slot.bytes)
    }
}

struct Job {
    bucket: PathBuf,
    payload: Identity,
    key: PathBuf,
    slot: Slot,
    active: bool,
    used_at: u64,
    age: u64,
    discard: bool,
}

fn candidates(root: &Path, boot: &str) -> io::Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for item in root.read_dir()? {
        let bucket = item?.path();
        if super::journal::pending(&bucket) {
            continue;
        }
        let entry = disk::entry(&bucket, boot)?;
        let Some(pool) = entry.packages else { continue };
        let active = disk::pin(&bucket).is_err();
        let ages = pool.activity();
        for (key, slot) in pool.slots {
            let (age, work) = if slot.output {
                (slot.stamp, 0)
            } else {
                ages[&slot.package]
            };
            if slot.bytes > 0 && slot.pending == 0 && valid(&key) && age != u64::MAX {
                jobs.push(Job {
                    bucket: bucket.clone(),
                    payload: entry.payload,
                    key,
                    discard: pool.trial.is_some_and(|trial| !trial.keep(&slot, work)),
                    slot,
                    active,
                    used_at: entry.used_at,
                    age,
                });
            }
        }
    }
    jobs.sort_by(|a, b| a.rank().cmp(&b.rank()));
    Ok(jobs)
}

#[derive(Clone, Copy)]
enum Action {
    Save,
    Pack,
}

struct Batch<'a> {
    action: Action,
    units: &'a [Job],
}

/// Exhaust idle worktrees before touching a live one's finished packages.
/// All notes of one package leave together, even across several targets.
fn order(jobs: &[Job]) -> Vec<Batch<'_>> {
    let mut plan = Vec::new();
    for tree in jobs.chunk_by(|a, b| a.bucket == b.bucket) {
        let (notes, outputs) = tree.split_at(tree.partition_point(|job| !job.slot.output));
        for units in notes.chunk_by(|a, b| a.slot.package == b.slot.package) {
            plan.push(Batch {
                action: Action::Save,
                units,
            });
        }
        if !tree[0].active {
            for action in [Action::Pack, Action::Save] {
                for unit in outputs.chunks(1) {
                    plan.push(Batch {
                        action,
                        units: unit,
                    });
                }
            }
        }
    }
    plan
}

/// A trial only retires idle checkouts. A whole checkout's notes form one
/// batch. Outputs must be materialized, even when the notes are cheap to lose.
fn idle_trees(jobs: &[Job], mode: Outputs) -> Vec<Batch<'_>> {
    let mut notes = Vec::new();
    let mut outputs = Vec::new();
    for tree in jobs.chunk_by(|a, b| a.bucket == b.bucket) {
        if tree[0].active {
            continue;
        }
        let (sessions, artifacts) = tree.split_at(tree.partition_point(|j| !j.slot.output));
        if !sessions.is_empty() {
            notes.push(Batch {
                action: Action::Save,
                units: sessions,
            });
        }
        for unit in artifacts.chunks(1) {
            if mode == Outputs::AsNow {
                notes.push(Batch {
                    action: Action::Pack,
                    units: unit,
                });
                notes.push(Batch {
                    action: Action::Save,
                    units: unit,
                });
            } else {
                outputs.push(Batch {
                    action: Action::Save,
                    units: unit,
                });
            }
        }
    }
    outputs.extend(notes);
    outputs
}

impl Job {
    /// Packing removes the output names. Keep using the compiler's original
    /// target kind even when only an archive remains.
    fn shutdown_order(&self) -> (bool, bool, std::cmp::Reverse<(u64, u64)>) {
        (
            self.slot.output,
            self.slot.program,
            std::cmp::Reverse((self.used_at, self.slot.stamp)),
        )
    }

    fn rank(&self) -> (bool, u64, &Path, bool, u64, &str) {
        (
            self.active,
            self.used_at,
            &self.bucket,
            self.slot.output,
            self.age,
            &self.slot.package,
        )
    }

    fn save(&self, boot: &str, stage: Stage, written: &AtomicU64) -> io::Result<()> {
        let _owner = self
            .slot
            .output
            .then(|| disk::pin(&self.bucket))
            .transpose()?;
        let ram = self.bucket.join(disk::PAYLOAD).join(&self.key);
        let disk = &self.slot.source;
        let _saving = FileLock::try_exclusive(std::fs::File::open(&ram)?)?;
        if Identity::of(&disk.symlink_metadata()?) != self.slot.identity {
            return Err(rustix::io::Errno::STALE.into());
        }
        let publish = (!self.discard)
            .then(|| stage(&ram, disk, written))
            .transpose()?;
        {
            let _lock = lock(&self.bucket)?;
            let entry = disk::entry(&self.bucket, boot)?;
            if !entry
                .packages
                .as_ref()
                .and_then(|p| p.slots.get(&self.key))
                .is_some_and(|s| s.stamp == self.slot.stamp && s.pending == 0)
            {
                return Err(rustix::io::Errno::STALE.into());
            }
        }
        if let Some(publish) = publish {
            publish()?;
        }
        let _lock = lock(&self.bucket)?;
        let mut entry = disk::entry(&self.bucket, boot)?;
        let _idle =
            if !self.slot.output && entry.packages.as_ref().is_some_and(|p| p.trial.is_some()) {
                if entry.used_at != self.used_at {
                    return Err(rustix::io::Errno::STALE.into());
                }
                Some(disk::pin(&self.bucket)?)
            } else {
                None
            };
        let _pin = FileLock::try_exclusive(pin(&self.bucket, &self.key)?)?;
        let slot = entry
            .packages
            .as_mut()
            .and_then(|p| p.slots.get_mut(&self.key))
            .filter(|s| s.stamp == self.slot.stamp && s.pending == 0)
            .ok_or(rustix::io::Errno::STALE)?;
        if entry.payload != self.payload || Identity::of(&disk.symlink_metadata()?) != slot.identity
        {
            return Err(rustix::io::Errno::STALE.into());
        }
        self.remove()?;
        entry.retained = entry.retained.saturating_sub(slot.bytes);
        entry.idle = entry.idle.map(|n| n.saturating_sub(slot.bytes));
        slot.bytes = 0;
        slot.work_us = 0;
        disk::save(&self.bucket, &entry)
    }

    fn pack(&self, caller: &Path, boot: &str, pack: super::Pack) -> io::Result<u64> {
        let _owner = disk::pin(&self.bucket)?;
        let ram = self.bucket.join(disk::PAYLOAD).join(&self.key);
        let extra = self.slot.bytes;
        {
            let _lock = lock(caller)?;
            let (usage, mut entry) = super::usage(caller, boot)?;
            let pool = entry.packages.as_ref().ok_or(rustix::io::Errno::INVAL)?;
            if usage.pending.saturating_add(extra) > disk::free(caller)? {
                return Ok(0);
            }
            if !super::room(&entry, pool, &usage, extra)? {
                return Ok(0);
            }
            entry.growth = super::sum(entry.growth, extra)?;
            disk::save(caller, &entry)?;
        }
        let packed = pack(&ram, &self.slot.source);
        let _lock = lock(caller)?;
        let mut entry = disk::entry(caller, boot)?;
        entry.growth = entry.growth.saturating_sub(extra);
        disk::save(caller, &entry)?;
        packed?;
        let bytes = super::measured(&self.bucket, &self.key)?;
        let mut entry = disk::entry(&self.bucket, boot)?;
        let slot = entry
            .packages
            .as_mut()
            .and_then(|p| p.slots.get_mut(&self.key))
            .ok_or(rustix::io::Errno::STALE)?;
        let freed = slot.bytes.saturating_sub(bytes);
        slot.bytes = bytes;
        entry.retained = entry.retained.saturating_sub(freed);
        entry.idle = entry.idle.map(|size| size.saturating_sub(freed));
        disk::save(&self.bucket, &entry)?;
        Ok(freed)
    }

    fn remove(&self) -> io::Result<()> {
        remove(&self.bucket, self.payload, &self.key)
    }
}

pub(super) fn remove(path: &Path, payload: Identity, key: &Path) -> io::Result<()> {
    let bucket = tree::Bucket::open(path)?;
    let target = tree::Target::open(&bucket, payload)?;
    let dir = tree::open_at(&target.dir, parent(key)?, tree::DIRECTORY)?;
    let name = key.file_name().ok_or(rustix::io::Errno::INVAL)?;
    let package = tree::open_at(&dir, Path::new(name), tree::DIRECTORY)?;
    let id = tree::identity(&rustix::fs::fstat(&package)?);
    fastgate_base::fs::tree::clear(&package)?;
    tree::unlink(&dir, name, id, AtFlags::REMOVEDIR)
}

/// The last save is bounded by the service timeout. Every publication
/// stands alone, so an interrupted stop leaves ordinary crash recovery.
pub(super) fn shutdown(root: &Path, boot: &str, stage: Stage) -> io::Result<u64> {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(29);
    let written = AtomicU64::new(0);
    let mut jobs = candidates(root, boot)?;
    jobs.sort_by_key(Job::shutdown_order);
    for job in jobs {
        if std::time::Instant::now() >= end {
            break;
        }
        if let Err(why) = job.save(boot, stage, &written) {
            // A returning build can finish moving this unit back to disk
            // after the snapshot but before the saver reaches it.
            let moved = disk::entry(&job.bucket, boot)
                .ok()
                .and_then(|e| e.packages)
                .is_some_and(|p| {
                    p.slots
                        .get(&job.key)
                        .is_some_and(|s| s.bytes == 0 && s.pending == 0)
                });
            if !moved {
                eprintln!("fastgate: could not save {}: {why}", job.key.display());
            }
        }
    }
    Ok(written.load(Ordering::Relaxed))
}

pub(super) fn dirty(root: &Path, boot: &str) -> io::Result<bool> {
    for item in root.read_dir()? {
        let path = item?.path();
        if super::journal::pending(&path) {
            continue;
        }
        let entry = disk::entry(&path, boot)?;
        if entry
            .packages
            .is_some_and(|pool| pool.slots.values().any(|s| s.pending > 0 || s.bytes > 0))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builds::packages::{Publish, reserve, tests::fixture, usage};
    use std::fs;

    #[test]
    fn an_edit_overtakes_a_slow_save_without_losing_the_new_generation() {
        let (temp, cache, dir) = fixture();
        let bucket = parent(&cache.dir).unwrap();
        for name in ["a", "b"] {
            let path = dir.join(name);
            let pin = reserve(&path, temp.path(), 4096).unwrap();
            fs::create_dir(&path).unwrap();
            fs::write(path.join("work"), b"old").unwrap();
            // A child started by a parallel test can inherit this compiler
            // descriptor. End the simulated compiler's lock explicitly.
            pin.unlock().unwrap();
        }
        usage(bucket, &cache.boot).unwrap();
        let jobs = candidates(parent(bucket).unwrap(), &cache.boot).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].key, Path::new("workspace/a"));
        fn edit(ram: &Path, source: &Path, _: &AtomicU64) -> io::Result<Publish> {
            let _writer = reserve(ram, source, 0)?;
            fs::write(ram.join("work"), "new")?;
            Ok(Box::new(|| panic!("a late save published")))
        }
        let written = AtomicU64::new(0);
        let error = jobs[0].save(&cache.boot, edit, &written).unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::STALE.raw_os_error())
        );
        assert_eq!(fs::read(dir.join("a/work")).unwrap(), b"new");
        jobs[1]
            .save(&cache.boot, |_, _, _| Ok(Box::new(|| Ok(()))), &written)
            .unwrap();
        assert!(!dir.join("b").exists());
        assert!(cache.directory().is_dir());
    }
}

#[cfg(test)]
mod pressure;
