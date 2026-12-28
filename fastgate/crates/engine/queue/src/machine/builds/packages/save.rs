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
                        let notes = jobs.iter().filter(|job| !job.slot.output);
                        let units = jobs.iter().filter(|job| job.slot.output);
                        for (job, packing) in notes
                            .map(|j| (j, false))
                            .chain(units.clone().map(|j| (j, true)))
                            .chain(units.map(|j| (j, false)))
                        {
                            if left == 0 || stop.load(Ordering::Acquire) {
                                break;
                            }
                            let freed = if packing {
                                job.pack(&bucket, &boot, pack)
                            } else {
                                job.save(&boot, stage, &written).map(|()| job.slot.bytes)
                            };
                            if let Ok(freed) = freed {
                                left = left.saturating_sub(freed);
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
}

fn candidates(root: &Path, boot: &str) -> io::Result<Vec<Job>> {
    let mut jobs = Vec::new();
    for item in root.read_dir()? {
        let bucket = item?.path();
        let entry = disk::entry(&bucket, boot)?;
        let Some(pool) = entry.packages else { continue };
        for (key, slot) in pool.slots {
            if slot.bytes > 0 && slot.pending == 0 && valid(&key) {
                jobs.push(Job {
                    bucket: bucket.clone(),
                    payload: entry.payload,
                    key,
                    slot,
                });
            }
        }
    }
    jobs.sort_by_key(|job| job.slot.stamp);
    Ok(jobs)
}

impl Job {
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
