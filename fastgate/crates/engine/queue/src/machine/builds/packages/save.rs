//! The run owns one sleeping saver. Compilers signal pressure without waiting for a reply.
//! Stage with no catalogue lock. A writer that returns meanwhile invalidates the copy.

use super::{Identity, Slot, Stage, disk, lock, parent, pin, tree, valid};
use fastgate_base::fs::flock::FileLock;
use rustix::fs::AtFlags;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub(in crate::machine::builds) struct Saver {
    pub(super) address: String,
    written: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
}

fn address(name: &str) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(name.as_bytes())
}

pub(super) fn wake(name: &str, amount: u64) {
    let send = || -> io::Result<()> {
        let socket = UnixDatagram::unbound()?;
        socket.set_nonblocking(true)?;
        socket.send_to_addr(&amount.to_le_bytes(), &address(name)?)?;
        Ok(())
    };
    let _ = send();
}

impl Saver {
    pub(super) fn start(
        bucket: &Path,
        boot: &str,
        stage: Stage,
        pack: super::Pack,
    ) -> io::Result<Self> {
        let name = format!(
            "fastgate-{}-{}",
            std::process::id(),
            rustix::fs::stat(bucket)?.st_ino
        );
        let socket = UnixDatagram::bind_addr(&address(&name)?)?;
        let written = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let saver = Self {
            address: name,
            written: written.clone(),
            stop: stop.clone(),
        };
        let bucket = bucket.to_owned();
        let root = parent(&bucket)?.to_owned();
        let boot = boot.to_owned();
        std::thread::Builder::new()
            .name("save-notes".into())
            .spawn(move || {
                let mut bytes = [0; 8];
                while let Ok(8) = socket.recv(&mut bytes) {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let target = u64::from_le_bytes(bytes);
                    let Ok((usage, _)) =
                        lock(&bucket).and_then(|_lock| super::usage(&bucket, &boot))
                    else {
                        continue;
                    };
                    let need = usage.used.saturating_sub(target);
                    if need == 0 {
                        continue;
                    }
                    if let Ok(jobs) = candidates(&root, &boot) {
                        let mut left = need;
                        for batch in order(&jobs) {
                            if left == 0 || stop.load(Ordering::Acquire) {
                                break;
                            }
                            for job in batch.units {
                                if stop.load(Ordering::Acquire) {
                                    break;
                                }
                                let freed = match batch.action {
                                    Action::Pack => job.pack(&bucket, &boot, pack),
                                    Action::Save => {
                                        job.save(&boot, stage, &written).map(|()| job.slot.bytes)
                                    }
                                };
                                left = left.saturating_sub(freed.unwrap_or_default());
                            }
                        }
                    }
                }
            })?;
        Ok(saver)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }
}

impl Drop for Saver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        wake(&self.address, 0);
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
}

fn candidates(root: &Path, boot: &str) -> io::Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for item in root.read_dir()? {
        let bucket = item?.path();
        let entry = disk::entry(&bucket, boot)?;
        let Some(pool) = entry.packages else { continue };
        let active = disk::pin(&bucket).is_err();
        let mut ages = std::collections::BTreeMap::new();
        for slot in pool.slots.values().filter(|slot| !slot.output) {
            let age = ages.entry(slot.package.clone()).or_insert(0u64);
            *age = if slot.pending > 0 {
                u64::MAX
            } else {
                (*age).max(slot.stamp)
            };
        }
        for (key, slot) in pool.slots {
            let age = if slot.output {
                slot.stamp
            } else {
                ages[&slot.package]
            };
            if slot.bytes > 0 && slot.pending == 0 && valid(&key) && age != u64::MAX {
                jobs.push(Job {
                    bucket: bucket.clone(),
                    payload: entry.payload,
                    key,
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
        let publish = stage(&ram, disk, written)?;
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
        publish()?;
        let _lock = lock(&self.bucket)?;
        let mut entry = disk::entry(&self.bucket, boot)?;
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
            if usage.used.saturating_add(extra) > pool.budget
                || usage.pending.saturating_add(extra) > disk::free(caller)?
            {
                return Ok(0);
            }
            super::room(&entry, pool, usage, extra)?;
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
        let entry = disk::entry(&item?.path(), boot)?;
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
            let _pin = reserve(&path, temp.path(), 4096).unwrap();
            fs::create_dir(&path).unwrap();
            fs::write(path.join("work"), b"old").unwrap();
        }
        usage(bucket, &cache.boot).unwrap();
        let jobs = candidates(parent(bucket).unwrap(), &cache.boot).unwrap();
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
mod pressure {
    use super::*;
    use crate::builds::packages::Pool;

    fn job(tree: &str, package: &str, age: u64, bytes: u64, output: bool) -> Job {
        let identity = Identity { dev: 0, ino: 0 };
        let slot = Slot {
            source: tree.into(),
            identity,
            stamp: age,
            estimate: bytes,
            output,
            program: false,
            package: package.into(),
            bytes,
            pending: 0,
        };
        Job {
            bucket: tree.into(),
            payload: identity,
            key: package.into(),
            slot,
            active: tree == "a",
            used_at: if tree == "a" { 1 } else { 2 },
            age,
        }
    }

    #[test]
    fn shutdown_prefers_recent_worktrees_notes_then_libraries_even_when_packed() {
        let mut program = job("b", "test", 12, 10, true);
        program.slot.program = true;
        let mut jobs = [
            program,
            job("a", "lib", 1, 10, true),
            job("a", "old", 10, 10, false),
            job("b", "new", 2, 10, false),
        ];
        jobs.sort_by_key(Job::shutdown_order);
        assert_eq!(jobs.map(|j| j.slot.package), ["new", "old", "lib", "test"]);
    }

    #[test]
    fn the_idle_tree_gives_up_whole_packages_then_packs_before_active_notes_leave() {
        let pool = Pool {
            budget: 12 << 30,
            ..Pool::default()
        };
        let mut jobs = [
            job("a", "waiting", 1, 5_810_941_952, false),
            job("b", "lib", 4, 1_041_174_528, true),
            job("b", "old", 2, 1_000_000_000, false),
            job("b", "new", 3, 1_991_900_160, false),
            job("b", "old", 2, 1_000_000_000, false),
        ];
        assert!(jobs.iter().map(|j| j.slot.bytes).sum::<u64>() < pool.budget);
        jobs.sort_by(|a, b| a.rank().cmp(&b.rank()));
        let plan = order(&jobs);
        assert_eq!(plan[0].units.len(), 2);
        assert_eq!(plan[1].units[0].slot.package, "new");
        assert!(matches!(plan[2].action, Action::Pack));
        assert_eq!(plan[2].units[0].slot.bytes, 1_041_174_528);
        assert!(matches!(plan[3].action, Action::Save));
        assert_eq!(plan[4].units[0].bucket, Path::new("a"));
    }
}
