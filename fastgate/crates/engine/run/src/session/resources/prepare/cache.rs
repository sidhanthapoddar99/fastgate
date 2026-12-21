//! An atomic receipt publishes the copy. An incomplete generation can
//! never be read. The lock pins it until the borrower owns separate files.
pub(super) mod files;
mod pending;
use super::super::remove_private as remove;
use fastgate_base::fs::{
    claimed::Claimed,
    dir::Dir,
    flock::{self, FileLock},
};
use fastgate_store::Area;
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Instant};

const RECEIPT: &str = "generation.json";

pub(super) struct Slot {
    _lock: FileLock,
    root: Claimed,
    key: String,
    pending: Claimed,
    staged: std::cell::Cell<bool>,
    pub(super) waited: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Seal {
    generation: fastgate_base::RunId,
    id: (u64, u64),
    digest: Option<String>,
}

impl Slot {
    pub(super) fn lock(
        home: &Path,
        key: &str,
        until: Instant,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let area = Area::Resources.path(home);
        let cache = area.join("prepared");
        let path = cache.join(key);
        let pending = area.join("preparing");
        for dir in [&area, &cache, &path, &pending] {
            // Lost cache directories cost a rebuild. Every handout verifies the copy.
            let _ = fastgate_store::entry_dir(dir).map_err(|d| d.cause)?;
        }
        let pending = Claimed::open_private(&pending)?;
        pending::sweep(&pending, &cache, key)?;
        let (root, file) = open(&path)?;
        let (lock, waited) = match file.try_lock() {
            Ok(()) => (FileLock::from_locked(file), false),
            Err(std::fs::TryLockError::WouldBlock) => {
                // Never wait on an already replaced folder. A contended
                // handout also needs fresh evidence from the borrower.
                Claimed::reopen_claim(&path, root.identity())?;
                let lock = FileLock::exclusive_until(file, until, check, |_| {
                    "cannot acquire preparation lock before the deadline".to_owned()
                })?;
                (lock, true)
            }
            Err(std::fs::TryLockError::Error(_)) => {
                return Err("cannot claim preparation lock".into());
            }
        };
        Claimed::reopen_claim(&path, root.identity())?;
        pending::recover(&pending, &root, key)?;
        Ok(Self {
            root,
            _lock: lock,
            pending,
            staged: Default::default(),
            waited,
            key: key.to_owned(),
        })
    }

    pub(super) fn restore(
        &self,
        target: &mut Claimed,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<bool, String> {
        let Some(record) = self.root.read_bounded(RECEIPT, 4096)? else {
            return Ok(false);
        };
        let Ok(seal) = serde_json::from_slice::<Seal>(&record) else {
            // A torn record grants no authority over the old directory.
            return Ok(false);
        };
        let path = self.root.path().join(seal.generation.as_str());
        if !path
            .try_exists()
            .map_err(|_| "cannot inspect prepared files")?
        {
            return Ok(false);
        }
        let source = Claimed::reopen_claim(&path, seal.id)?;
        if let Some(expected) = seal.digest {
            let actual = files::transfer(&self.key, &source, Some(target), check)?;
            if actual.as_deref() == Some(&expected) {
                return Ok(true);
            }
            // The bad bytes reached only the new private copy. Remove
            // both verified directories before running a fresh builder.
            remove(target)?;
            *target = Claimed::claim(target.path())?;
        }
        remove(&source)?;
        Ok(false)
    }

    pub(super) fn stage(
        &self,
        source: &Claimed,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<Option<Seal>, String> {
        let generation = fastgate_base::RunId::generate();
        let target = self.root.claim_child(generation.as_str())?;
        let id = target.identity();
        let record = serde_json::to_vec(&Seal {
            generation: generation.clone(),
            id,
            digest: None,
        })
        .map_err(|_| "invalid staging receipt")?;
        if let Err(why) = self.pending.replace(&self.key, &record) {
            remove(&target)?;
            return Err(why);
        }
        self.staged.set(true);
        let digest = files::transfer(&self.key, source, Some(&target), check)?;
        if digest.is_none() {
            return Ok(None);
        }
        Ok(Some(Seal {
            generation,
            id,
            digest,
        }))
    }

    pub(super) fn publish(&self, seal: Seal) -> Result<(), String> {
        let bytes = serde_json::to_vec(&seal).map_err(|_| "cannot encode prepared result")?;
        self.root.replace(RECEIPT, &bytes)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Run before releasing the key. On uncertainty leave the pending
        // receipt for the next owner to verify.
        if self.staged.get() {
            let _ = pending::recover(&self.pending, &self.root, &self.key);
        }
    }
}

fn open(path: &Path) -> Result<(Claimed, std::fs::File), String> {
    let dir = Dir::open_unlinked(path).map_err(|_| "cannot open preparation directory")?;
    let id = dir
        .id()
        .map_err(|_| "cannot verify preparation directory")?;
    let root = Claimed::reopen_claim(path, (id.device, id.inode))?;
    let file = flock::folder_lock_file(dir).map_err(|_| "cannot open preparation lock")?;
    Ok((root, file))
}

#[cfg(test)]
mod tests;
