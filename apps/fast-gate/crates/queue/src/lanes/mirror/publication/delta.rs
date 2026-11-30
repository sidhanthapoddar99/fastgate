use super::{Mirror, MountIntent, PublishedSource, SourceTree};
use crate::lanes::mirror::manifest::{invalid_source_path, validate_path};
use crate::lanes::{Generation, LanePins};
use crate::model::Registration;
use rustix::io::Errno;
use std::collections::{BTreeMap, btree_map::Entry};
use std::io;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

/// Cache eligibility is decided by the caller before it asks the mirror to freeze any bytes.
pub enum CacheSourceUse {
    Ineligible,
    Eligible { view_policy: [u8; 32] },
}

/// A declared change in the verified logical snapshot. V1 advances regular files only.
pub enum SourceChange<'a> {
    Remove,
    File { bytes: &'a [u8], executable: bool },
}

/// The caller's exact, verified set of changes relative to the previously accepted manifest.
/// Capture those changes from an immutable tree or a protected working snapshot. An uncertain
/// change set requires a full freeze.
pub struct SourceDelta<'a> {
    pub base_manifest: [u8; 32],
    pub stamp: SystemTime,
    changes: BTreeMap<PathBuf, SourceChange<'a>>,
}

impl<'a> SourceDelta<'a> {
    pub fn from_verified_changes(
        base_manifest: [u8; 32],
        stamp: SystemTime,
        changes: impl IntoIterator<Item = (PathBuf, SourceChange<'a>)>,
    ) -> fast_gate_diag::Result<Self> {
        let mut entries = BTreeMap::new();
        for (path, change) in changes {
            validate_path(&path)?;
            match entries.entry(path) {
                Entry::Vacant(slot) => {
                    slot.insert(change);
                }
                Entry::Occupied(slot) => return Err(invalid_source_path(slot.key())),
            }
        }
        Ok(Self {
            base_manifest,
            stamp,
            changes: entries,
        })
    }
}

#[cfg(test)]
mod tests;

/// Immutably shared with the read-only publisher while a generation is mounted. Only the
/// sole remaining owner may advance it. A failed mutation invalidates the source.
pub struct CachedSource {
    generation: Generation,
    tree: Option<Arc<SourceTree>>,
    policy: [u8; 32],
}

impl Mirror {
    pub fn capture_cache_source(
        &self,
        eligible: CacheSourceUse,
        pins: &LanePins,
        owner: (&Generation, &Registration),
        frozen_bytes: NonZeroU64,
    ) -> io::Result<Option<CachedSource>> {
        let CacheSourceUse::Eligible { view_policy } = eligible else {
            return Ok(None);
        };
        let (generation, registration) = owner;
        if !pins.can_publish_source(generation, registration) {
            return Err(Errno::STALE.into());
        }
        let tree = self.freeze_for_cargo(pins, generation, frozen_bytes)?;
        Ok(Some(CachedSource {
            generation: generation.clone(),
            tree: Some(tree),
            policy: view_policy,
        }))
    }
}

impl CachedSource {
    pub fn publish(
        &self,
        pins: &mut LanePins,
        registration: &Registration,
        mount_intent: &MountIntent,
        logical_root: &Path,
    ) -> io::Result<PublishedSource> {
        if !pins.can_publish_source(&self.generation, registration) {
            return Err(Errno::STALE.into());
        }
        let tree = self.tree.as_ref().ok_or(Errno::STALE)?;
        PublishedSource::mount_expected(
            Arc::clone(tree),
            pins,
            (&self.generation, registration),
            mount_intent,
            logical_root,
            self.policy,
        )
    }

    pub fn manifest_digest(&self) -> io::Result<[u8; 32]> {
        self.tree
            .as_ref()
            .map(|tree| tree.digest())
            .ok_or_else(|| Errno::STALE.into())
    }

    /// Bytes in all packs still referenced by the source, including obsolete slices of a pack
    /// with live references. OS page, metadata and scratch charges are additional.
    pub fn retained_bytes(&self) -> io::Result<u64> {
        self.tree
            .as_ref()
            .map(|tree| tree.retained())
            .ok_or_else(|| Errno::STALE.into())
    }

    /// Advance from the expected manifest under the new writer's grant. The prior view must
    /// have fully retired. Reserve enough bytes for both the old and new packs before copying.
    pub fn advance(
        &mut self,
        pins: &LanePins,
        owner: (&Generation, &Registration),
        delta: &SourceDelta<'_>,
        frozen_bytes: NonZeroU64,
    ) -> io::Result<()> {
        let (generation, registration) = owner;
        if !generation.follows(&self.generation)
            || !pins.can_publish_source(generation, registration)
            || self.manifest_digest()? != delta.base_manifest
        {
            return Err(Errno::STALE.into());
        }
        let tree = Arc::get_mut(self.tree.as_mut().ok_or(Errno::STALE)?).ok_or(Errno::BUSY)?;
        if let Some(anchor) = pins.cargo_reuse(generation).map_err(|_| Errno::STALE)? {
            delta.check_warm_changes(anchor, &self.generation, tree)?;
        }
        if tree.links || !tree.valid_stamp(delta.stamp) {
            return Err(Errno::OPNOTSUPP.into());
        }
        let batch = tree.pack(delta.files(), frozen_bytes.get())?;
        let result = delta
            .remove_from(tree)
            .and_then(|()| tree.add_batch(batch, delta.stamp));
        if result.is_err() {
            self.tree = None;
        } else {
            self.generation = generation.clone();
        }
        result
    }
}

impl<'a> SourceDelta<'a> {
    fn check_warm_changes(
        &self,
        anchor: &crate::lanes::CargoAnchor,
        prior: &Generation,
        tree: &SourceTree,
    ) -> io::Result<()> {
        if &anchor.generation != prior
            || anchor.manifest != self.base_manifest
            || self.stamp <= anchor.newest
            || !self.changes.is_empty()
        {
            return Err(Errno::STALE.into());
        }
        for (path, change) in &self.changes {
            if !matches!(change, SourceChange::File { .. }) || tree.regular_mtime(path).is_none() {
                return Err(Errno::OPNOTSUPP.into());
            }
        }
        Ok(())
    }

    fn files(&self) -> impl Iterator<Item = (&Path, &'a [u8], bool)> {
        self.changes
            .iter()
            .filter_map(|(path, change)| match change {
                SourceChange::Remove => None,
                SourceChange::File { bytes, executable } => {
                    Some((path.as_path(), *bytes, *executable))
                }
            })
    }

    fn remove_from(&self, tree: &mut SourceTree) -> io::Result<()> {
        for (path, change) in self.changes.iter().rev() {
            if matches!(change, SourceChange::Remove) {
                tree.remove(path)?;
            }
        }
        Ok(())
    }
}
