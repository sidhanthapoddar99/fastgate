//! Private working directories for recipe blocks. Only a completed step leaves reusable files.
use super::{Cache, Entry, Lease, disk, packages, tree};
use crate::machine::temp::recipe::Watch;
use fastgate_base::time::now_ms;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Component, Path, PathBuf};

#[cfg(test)]
mod tests;

/// A checkout-relative fallback and the fully qualified block that owns it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Slot {
    block: String,
    directory: PathBuf,
    ready: bool,
    pub(super) initial: u64,
    pub(super) grant: u64,
}

impl Slot {
    pub(super) fn key(&self, checkout: &Path) -> io::Result<String> {
        if self.block.is_empty()
            || self.directory.as_os_str().is_empty()
            || self
                .directory
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(io::Error::other("invalid recipe RAM cache owner"));
        }
        let mut hash = Sha256::new();
        for field in [
            checkout.as_os_str().as_encoded_bytes(),
            self.block.as_bytes(),
            self.directory.as_os_str().as_encoded_bytes(),
        ] {
            fastgate_base::hash::feed(&mut hash, field);
        }
        Ok(format!(
            "recipe-{}",
            fastgate_base::hex::encode(hash.finalize())
        ))
    }

    pub(super) fn block(&self) -> &str {
        &self.block
    }
}

impl Entry {
    pub(super) fn key(checkout: &Path, recipe: Option<&Slot>) -> io::Result<String> {
        match recipe {
            Some(slot) => slot.key(checkout),
            None => Ok(fastgate_store::ProjectId::from_git_common_dir(checkout).folder_name()),
        }
    }
}

pub(super) struct Request {
    pub slot: Slot,
    pub capacity: u64,
}

impl Request {
    fn new(block: &str, directory: &Path, capacity: u64) -> Self {
        Self {
            slot: Slot {
                block: block.into(),
                directory: directory.into(),
                ready: false,
                initial: 0,
                grant: 0,
            },
            capacity,
        }
    }
}

/// Leave the same quarter of headroom for the workload and the measured folder.
fn padded(bytes: u64) -> u64 {
    bytes.saturating_add(bytes.div_ceil(4))
}

fn reservation(bytes: u64, peak: u64, memory: u64) -> Result<(u64, u64), String> {
    if bytes == 0 || peak == 0 {
        return Err("the recipe has no complete disk measurement".into());
    }
    let grant = memory.saturating_sub(padded(peak));
    if grant == 0 {
        return Err("the run needs its memory for the measured recipe peak".into());
    }
    Ok((padded(bytes), grant))
}

impl Lease {
    /// Measure the first successful disk build without following any directory links.
    pub fn recipe_measurement(&self, directory: &Path) -> io::Result<(u64, u64)> {
        use rustix::fs::{self, Mode};
        let slice = self
            .enclosing_slice()
            .map_err(|d| io::Error::other(d.cause))?
            .ok_or_else(|| io::Error::other("the recipe has no verified memory slice"))?;
        let root = fs::open(
            &self.record().ticket.who.worktree,
            tree::DIRECTORY,
            Mode::empty(),
        )?;
        let output = tree::open_at(&root, directory, tree::DIRECTORY)?;
        let bytes = super::recipe_bytes(&output)?;
        Ok((bytes, crate::machine::cgroup::peak(&slice)?))
    }

    /// Reserve the additional bytes needed to reach the measured capacity, within this grant.
    pub fn recipe_folder(
        &self,
        block: &str,
        directory: &Path,
        bytes: u64,
        peak: u64,
        budget: u64,
    ) -> Result<RecipeFolder, String> {
        let (capacity, grant) = reservation(bytes, peak, self.runner_memory())?;
        let request = Request::new(block, directory, capacity);
        let cache = self.claim_folder(budget, grant, Some(request))?;
        let mut folder = RecipeFolder::new(cache);
        let watch = Watch::start(
            &self.registration(),
            folder.directory(),
            folder.capacity(),
            folder.cache.growth,
        );
        folder.watch =
            Some(watch.map_err(|e| format!("cannot monitor the recipe RAM cache: {e}"))?);
        Ok(folder)
    }
}

/// A checked-out folder is pinned until the commands and cleanup have stopped.
pub struct RecipeFolder {
    cache: Cache,
    started_ms: u64,
    watch: Option<Watch>,
}

impl RecipeFolder {
    fn new(cache: Cache) -> Self {
        Self {
            cache,
            started_ms: now_ms(),
            watch: None,
        }
    }

    pub fn with_expiry(self, home: &Path, after: Option<std::time::Duration>) -> Self {
        Self {
            cache: self.cache.with_expiry(home, after),
            ..self
        }
    }

    pub fn directory(&self) -> &Path {
        self.cache.directory()
    }

    pub fn capacity(&self) -> u64 {
        self.cache.retained.saturating_add(self.cache.growth)
    }

    /// Only publish a successful generation. A failure or an unwinding caller leaves the
    /// marker unready, so the next claim discards the partial contents.
    pub fn finish(self, passed: bool) -> io::Result<super::FolderUse> {
        let bucket = self
            .directory()
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?;
        let root = tree::Bucket::open(bucket)?;
        disk::verify_pin(&root, &self.cache._pin)?;
        let target = tree::Target::open(&root, self.cache.pinned_claim()?.1.payload)?;
        let mut walked = tree::Walked::since(self.started_ms);
        let bytes = tree::allocated(&target.dir, &mut walked)?;
        let over = bytes > self.capacity();
        let _lock = packages::lock(bucket)?;
        let (_, mut entry) = self.cache.pinned_claim()?;
        let slot = entry.recipe.as_mut().ok_or(io::ErrorKind::InvalidData)?;
        slot.ready = passed && !over;
        entry.retained = bytes;
        entry.growth = 0;
        entry.idle = Some(bytes);
        entry.used_at = now_ms();
        disk::save(bucket, &entry)?;
        if let Some(watch) = self.watch {
            watch.end(over && passed)?;
        }
        Ok(super::FolderUse {
            bytes,
            written: walked.fresh,
            over,
        })
    }
}

/// A killed writer has no success marker. It cannot leave a partial build to its successor.
pub(super) fn discard_incomplete(
    bucket: &Path,
    ours: &mut Option<(Entry, u64)>,
) -> io::Result<u64> {
    let Some((entry, bytes)) = ours else {
        return Ok(0);
    };
    if entry.recipe.as_ref().is_none_or(|slot| slot.ready) {
        return Ok(0);
    }
    let pin = disk::pin(bucket)?;
    disk::evict(bucket, entry, pin)?;
    let released = *bytes;
    *ours = None;
    Ok(released)
}
