//! The run owns one sleeping saver. Compilers signal pressure without waiting for a reply.
//! Stage with no catalogue lock. A writer that returns meanwhile invalidates the copy.

use super::{Identity, Slot, Stage, disk, lock, parent, pin, tree, valid};
use fastgate_base::fs::flock::FileLock;
use rustix::fs::AtFlags;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(super) struct Work<'a> {
    pub(super) bucket: &'a Path,
    pub(super) address: &'a str,
    pub(super) boot: &'a str,
    pub(super) written: &'a AtomicU64,
    pub(super) spilled: &'a AtomicU64,
    pub(super) stop: &'a AtomicBool,
    pub(super) stage: Stage,
}

impl Work<'_> {
    pub(super) fn reclaim(
        &self,
        mut need: (u64, u64),
        mut extend: impl FnMut() -> (u64, u64),
    ) -> io::Result<()> {
        let jobs = candidates(parent(self.bucket)?, self.boot)?;
        for batch in batches(&jobs, self.bucket) {
            let notes = !batch[0].slot.output;
            if need.0 == 0 || (notes && need.1 == 0) {
                need = extend();
                if need.0 == 0 || (notes && need.1 == 0) {
                    break;
                }
            }
            for job in batch {
                if self.stop.load(Ordering::Acquire) {
                    return Ok(());
                }
                let freed = self.free(job).unwrap_or_default();
                need.0 = need.0.saturating_sub(freed);
                if notes {
                    need.1 = need.1.saturating_sub(freed);
                }
            }
        }
        Ok(())
    }

    fn free(&self, job: &Job) -> io::Result<u64> {
        let before = self.written.load(Ordering::Relaxed);
        let owner = (job.bucket == self.bucket).then_some(self.address);
        job.save(self.boot, self.stage, self.written, owner)?;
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
    touched: bool,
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
        let active = disk::pin(&bucket).is_err();
        collect(&mut jobs, bucket, entry, active);
    }
    jobs.sort_by(|a, b| a.rank().cmp(&b.rank()));
    Ok(jobs)
}

fn collect(jobs: &mut Vec<Job>, bucket: PathBuf, entry: super::Entry, active: bool) {
    let Some(pool) = entry.packages else { return };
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
                discard: !pool.policy.keep(&slot, work),
                touched: active && pool.demand.touched.contains(&slot.package),
                slot,
                active,
                used_at: entry.used_at,
                age,
            });
        }
    }
}

/// The checkout and Cargo locks stay held during the copy. Only a
/// successful publication retires a valuable unit. The rest of the
/// tree can leave together after the last reader check.
pub(in crate::machine::builds) fn before_removal(
    path: &Path,
    entry: super::Entry,
    stage: Option<Stage>,
    removal: &disk::Removal,
    end: Option<std::time::Instant>,
) -> io::Result<()> {
    let mut jobs = Vec::new();
    let boot = entry.boot.clone();
    collect(&mut jobs, path.to_owned(), entry, false);
    jobs.retain(|job| !job.discard);
    jobs.sort_by_key(Job::shutdown_order);
    let written = AtomicU64::new(0);
    for job in jobs {
        // Check between units so a published copy always gets retired.
        if fastgate_base::stop::asked() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if end.is_some_and(|at| std::time::Instant::now() >= at) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        super::super::check_deadline()?;
        let stage = stage.ok_or_else(|| io::Error::other("no compiler saver available"))?;
        job.transfer(&boot, stage, &written, None, Some(removal))?;
    }
    Ok(())
}

/// Move idle outputs first, then whole idle trees. Only the requesting
/// tree can give up individual packages, oldest untouched package first.
fn batches<'a>(jobs: &'a [Job], caller: &Path) -> Vec<&'a [Job]> {
    let mut notes = Vec::new();
    let mut outputs = Vec::new();
    for tree in jobs.chunk_by(|a, b| a.bucket == b.bucket) {
        let (sessions, artifacts) = tree.split_at(tree.partition_point(|j| !j.slot.output));
        if !tree[0].active {
            if !sessions.is_empty() {
                notes.push(sessions);
            }
            outputs.extend(artifacts.chunks(1));
        } else if tree[0].bucket == caller {
            // The sort puts active trees last and groups all units of
            // a package under its latest use.
            notes.extend(
                sessions
                    .chunk_by(|a, b| a.slot.package == b.slot.package)
                    .filter(|package| !package[0].touched),
            );
        }
    }
    outputs.extend(notes);
    outputs
}

impl Job {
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

    fn save(
        &self,
        boot: &str,
        stage: Stage,
        written: &AtomicU64,
        owner: Option<&str>,
    ) -> io::Result<()> {
        self.transfer(boot, stage, written, owner, None)
    }

    fn transfer(
        &self,
        boot: &str,
        stage: Stage,
        written: &AtomicU64,
        owner: Option<&str>,
        removal: Option<&disk::Removal>,
    ) -> io::Result<()> {
        if self.slot.output && self.active {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let reader = if removal.is_some() {
            Some(FileLock::try_exclusive(pin(&self.bucket, &self.key)?)?)
        } else {
            None
        };
        let ram = self.bucket.join(disk::PAYLOAD).join(&self.key);
        let disk = &self.slot.source;
        let _saving = match std::fs::File::open(&ram) {
            Ok(file) => FileLock::try_exclusive(file)?,
            // A previous retirement unlinked the unit but did not
            // finish replacing the catalogue record.
            Err(e) if removal.is_some() && e.kind() == io::ErrorKind::NotFound => {
                return self.retire(boot, owner, reader);
            }
            Err(e) => return Err(e),
        };
        // A new build may take the checkout while we copy an idle output.
        // Only publication and retirement need the checkout pin. A returning
        // writer either still holds it or has changed the recorded generation.
        let staged = if self.source_intact(removal.is_some())? && !self.discard {
            Some(stage(&ram, disk, written)?)
        } else {
            None
        };
        let _owner = (self.slot.output && removal.is_none())
            .then(|| disk::pin(&self.bucket))
            .transpose()?;
        if let Some(publish) = staged {
            {
                let _lock = lock(&self.bucket)?;
                self.validate(&disk::entry(&self.bucket, boot)?, owner)?;
            }
            publish()?;
        }
        self.retire(boot, owner, reader)
    }

    fn source_intact(&self, retiring: bool) -> io::Result<bool> {
        // Only the exclusive owner of a retiring tree can drop an
        // orphan. Another save must still prove its disk destination.
        let intact = match self.slot.source.symlink_metadata() {
            Ok(meta) => Identity::of(&meta) == self.slot.identity,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !intact && !retiring {
            return Err(rustix::io::Errno::STALE.into());
        }
        Ok(intact)
    }

    fn retire(&self, boot: &str, owner: Option<&str>, reader: Option<FileLock>) -> io::Result<()> {
        let _lock = lock(&self.bucket)?;
        let mut entry = disk::entry(&self.bucket, boot)?;
        self.validate(&entry, owner)?;
        let _idle = (!self.slot.output && owner.is_none() && reader.is_none())
            .then(|| disk::pin(&self.bucket))
            .transpose()?;
        let retiring = reader.is_some();
        let _pin = match reader {
            Some(held) => held,
            None => FileLock::try_exclusive(pin(&self.bucket, &self.key)?)?,
        };
        let pool = entry.packages.as_mut().ok_or(rustix::io::Errno::STALE)?;
        let slot = pool
            .slots
            .get_mut(&self.key)
            .ok_or(rustix::io::Errno::STALE)?;
        if !retiring && Identity::of(&slot.source.symlink_metadata()?) != slot.identity {
            return Err(rustix::io::Errno::STALE.into());
        }
        if let Err(e) = self.remove()
            && !(retiring && e.kind() == io::ErrorKind::NotFound)
        {
            return Err(e);
        }
        entry.retained = entry.retained.saturating_sub(slot.bytes);
        entry.idle = entry.idle.map(|n| n.saturating_sub(slot.bytes));
        slot.bytes = 0;
        let work = std::mem::take(&mut slot.work_us);
        if !self.slot.output && work != 0 && !self.discard {
            pool.carry_work(&self.slot.package, work);
        }
        disk::save(&self.bucket, &entry)
    }

    // A sibling can start while a save is staging or publishing. Only
    // this run's own saver may remove notes under its checkout pin.
    fn validate(&self, entry: &super::Entry, owner: Option<&str>) -> io::Result<()> {
        let pool = entry.packages.as_ref().ok_or(rustix::io::Errno::STALE)?;
        let slot = pool.slots.get(&self.key).ok_or(rustix::io::Errno::STALE)?;
        if entry.payload != self.payload
            || entry.used_at != self.used_at
            || slot.stamp != self.slot.stamp
            || slot.pending != 0
            || owner.is_some_and(|id| {
                pool.wake != id || slot.output || pool.demand.touched.contains(&slot.package)
            })
        {
            return Err(rustix::io::Errno::STALE.into());
        }
        Ok(())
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
        if let Err(why) = job.save(boot, stage, &written, None) {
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
    use crate::builds::packages::{
        Publish, policy, reserve,
        tests::{finish_compiler, fixture},
        usage,
    };
    use std::fs;

    fn idle_output() -> (tempfile::TempDir, String, Job, PathBuf) {
        use crate::builds::packages::reserve_output;
        let (temp, cache, dir) = fixture();
        let bucket = parent(&cache.dir).unwrap();
        let boot = cache.boot.clone();
        let mut entry = disk::entry(bucket, &boot).unwrap();
        entry.packages.as_mut().unwrap().initial = 4096;
        disk::save(bucket, &entry).unwrap();
        let ram = dir.join("link-0123456789abcdef");
        let pin = reserve_output(&ram, temp.path(), 4096, false).unwrap();
        fs::create_dir(&ram).unwrap();
        fs::write(ram.join("output"), b"built").unwrap();
        finish_compiler(pin);
        usage(bucket, &boot).unwrap();
        let mut entry = disk::entry(bucket, &boot).unwrap();
        entry.slice = None;
        disk::save(bucket, &entry).unwrap();
        let root = parent(bucket).unwrap().to_owned();
        drop(cache);
        let mut jobs = candidates(&root, &boot).unwrap();
        assert_eq!(jobs.len(), 1);
        (temp, boot, jobs.pop().unwrap(), ram)
    }

    #[test]
    fn a_returning_checkout_can_take_the_pin_while_its_output_is_being_copied() {
        let (_temp, boot, job, ram) = idle_output();
        let restart = |_: &Path, source: &Path, _: &AtomicU64| -> io::Result<Publish> {
            let store = crate::Store::at(&source.join("queue")).unwrap();
            let next = crate::builds::fixture_cache(&store, source);
            Ok(Box::new(move || {
                drop(next);
                panic!("a returning checkout prevents late publication")
            }))
        };
        let why = job
            .save(&boot, restart, &AtomicU64::new(0), None)
            .unwrap_err();
        assert_eq!(why.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(fs::read(ram.join("output")).unwrap(), b"built");
    }

    #[test]
    fn a_completed_replacement_invalidates_the_staged_output_even_after_releasing_the_pin() {
        let (_temp, boot, job, ram) = idle_output();
        let replace = |ram: &Path, source: &Path, _: &AtomicU64| -> io::Result<Publish> {
            let staged = tempfile::NamedTempFile::new_in(source)?;
            fs::copy(ram.join("output"), staged.path())?;
            let store = crate::Store::at(&source.join("queue")).unwrap();
            let next = crate::builds::fixture_cache(&store, source);
            let bucket = parent(&next.dir)?;
            let mut entry = disk::entry(bucket, &next.boot)?;
            entry.slice = Some(source.to_owned());
            entry.growth = crate::builds::packages::CONTROL;
            disk::save(bucket, &entry)?;
            let pin = crate::builds::packages::reserve_output(ram, source, 4096, false)?;
            fs::write(ram.join("next"), b"new generation")?;
            fs::rename(ram.join("next"), ram.join("output"))?;
            finish_compiler(pin);
            usage(parent(&next.dir)?, &next.boot)?;
            drop(next);
            let destination = source.join("published");
            Ok(Box::new(move || {
                staged.persist(destination).map_err(|e| e.error)?;
                Ok(())
            }))
        };
        let error = job
            .save(&boot, replace, &AtomicU64::new(0), None)
            .unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::STALE.raw_os_error())
        );
        assert_eq!(fs::read(ram.join("output")).unwrap(), b"new generation");
        assert!(!job.slot.source.join("published").exists());
    }

    #[test]
    fn an_edit_overtakes_a_slow_save_without_losing_the_new_generation() {
        let (temp, cache, dir) = fixture();
        let bucket = parent(&cache.dir).unwrap();
        for name in ["a", "b"] {
            let path = dir.join(name);
            let pin = reserve(&path, temp.path(), 4096).unwrap();
            fs::create_dir(&path).unwrap();
            fs::write(path.join("work"), b"old").unwrap();
            let work = std::time::Duration::from_micros(policy::SAVE_AFTER_US);
            policy::compiled(&path, Some(work)).unwrap();
            finish_compiler(pin);
        }
        usage(bucket, &cache.boot).unwrap();
        let boot = cache.boot.clone();
        let root = parent(bucket).unwrap().to_owned();
        drop(cache);
        let jobs = candidates(&root, &boot).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].key, Path::new("workspace/a"));
        fn edit(ram: &Path, source: &Path, _: &AtomicU64) -> io::Result<Publish> {
            let _writer = reserve(ram, source, 0)?;
            fs::write(ram.join("work"), "new")?;
            Ok(Box::new(|| panic!("a late save published")))
        }
        let written = AtomicU64::new(0);
        let error = jobs[0].save(&boot, edit, &written, None).unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::STALE.raw_os_error())
        );
        assert_eq!(fs::read(dir.join("a/work")).unwrap(), b"new");
        jobs[1]
            .save(&boot, |_, _, _| Ok(Box::new(|| Ok(()))), &written, None)
            .unwrap();
        assert!(!dir.join("b").exists());
        assert!(dir.is_dir());
    }
}

#[cfg(test)]
mod pressure;
