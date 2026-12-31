//! The `.fastgate-old-builds/` retirement area: moving units aside under Cargo's
//! locks and deleting them after unlocking without racing another cleaner.

use super::{ASIDE, Cleaned, Folder, checkout, lane, measure, versions};
use fastgate_base::fs::dir::Dir;
use fastgate_base::fs::flock::{FileLock, folder_lock_file};
use fastgate_base::time::now_ms;
use measure::Freed;
use std::fs::{self, TryLockError};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

static BATCH_SEQ: AtomicUsize = AtomicUsize::new(0);

impl Folder {
    /// Beside a lane's build folder, because a lane that changes hands clears what is in it.
    pub(super) fn aside(&self) -> PathBuf {
        self.lane.as_ref().unwrap_or(&self.build).join(ASIDE)
    }

    /// Makes the folder for what is moved aside. No when something else has its name.
    pub(super) fn make_aside(&self) -> bool {
        let aside = self.aside();
        let _ = fs::create_dir(&aside);
        versions::is_folder(&aside) && checkout::same_disk(&self.build, &aside)
    }

    pub(super) fn make_batch(&self) -> Option<PathBuf> {
        let aside = self.aside();
        let (ms, pid) = (now_ms(), std::process::id());
        for _ in 0..64 {
            let seq = BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
            let batch = aside.join(format!("{ms}-{pid}-{seq}"));
            match fs::create_dir(&batch) {
                Ok(()) => return Some(batch),
                Err(why) if why.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return None,
            }
        }
        None
    }

    pub(super) fn retire(&self, old: Vec<PathBuf>) {
        if old.is_empty() {
            return;
        }
        let Some(batch) = self.make_batch() else {
            return;
        };
        for (index, path) in old.into_iter().enumerate() {
            // One that cannot be moved stays, and the next cleanup finds it again.
            let _ = fs::rename(path, batch.join(index.to_string()));
        }
    }

    /// What was moved aside and is still there.
    pub(super) fn batches(&self) -> Vec<PathBuf> {
        let aside = self.aside();
        if !checkout::same_disk(&self.build, &aside) {
            return Vec::new();
        }
        let batch = |dir: &PathBuf| {
            let name = dir.file_name()?.to_str()?;
            let mut parts = name.split('-');
            parts.next()?.parse::<u64>().ok()?;
            parts.next()?.parse::<u64>().ok()?;
            if let Some(third) = parts.next() {
                third.parse::<u64>().ok()?;
            }
            (parts.next().is_none() && checkout::same_disk(&aside, dir)).then_some(())
        };
        versions::folders(&aside)
            .into_iter()
            .filter(|it| batch(it).is_some())
            .collect()
    }

    pub(super) fn left(&self) -> Vec<PathBuf> {
        let batches = self.batches();
        batches
            .iter()
            .flat_map(|it| versions::folders(it))
            .filter(|path| {
                let name = path.file_name().and_then(|name| name.to_str());
                name.is_some_and(|name| {
                    name.parse::<usize>().is_ok() || versions::krate(name).is_some()
                }) && checkout::same_disk(&self.build, path)
            })
            .collect()
    }

    /// Exclusive lock on `.fastgate-old-builds/` so two cleaners never race inside `delete`.
    /// Returns `Some(None)` when the folder does not exist, `None` when another cleaner holds it.
    fn lock_aside(&self, wait: bool) -> Option<Option<FileLock>> {
        let aside = self.aside();
        if !checkout::same_disk(&self.build, &aside) {
            return Some(None);
        }
        let file = folder_lock_file(Dir::open(&aside).ok()?).ok()?;
        match wait {
            true => FileLock::exclusive(file).ok().map(Some),
            false => match FileLock::try_exclusive(file) {
                Ok(lock) => Some(Some(lock)),
                Err(TryLockError::WouldBlock | TryLockError::Error(_)) => None,
            },
        }
    }

    /// Deletes what was moved aside, one version after the other, until `until`.
    pub(super) fn delete(&self, until: Option<Instant>, cleaned: &mut Cleaned) {
        let Some(_held) = self.lock_aside(until.is_none()) else {
            return;
        };
        for version in self.left() {
            if until.is_some_and(|until| Instant::now() >= until) {
                cleaned.unfinished = true;
                return;
            }
            let size = match measure::freed_bytes(&version) {
                Freed::Bytes(size) => size,
                Freed::Gone => continue,
                Freed::Failed => {
                    cleaned
                        .failed
                        .push(format!("could not measure {}", version.display()));
                    continue;
                }
            };
            match lane::search::remove(&version) {
                Ok(()) => {
                    cleaned.bytes += size;
                    cleaned.versions += 1;
                }
                Err(why) => cleaned.failed.push(why),
            }
        }
        for batch in self.batches() {
            let _ = fs::remove_dir(batch);
        }
    }
}
