//! Materialize an explicit source snapshot under an owned directory before protected publication.

mod digest;
mod eviction;
mod freshness;
mod manifest;
mod ownership;
mod publication;
mod tree;

pub(crate) use publication::without_submounts;

pub use manifest::{MirrorManifest, Snapshot, Source};
#[cfg(feature = "test-machine")]
pub use publication::NoexecCheckout;
pub(super) use publication::recover_mount;
pub use publication::{
    CacheSourceUse, CachedSource, DirectoryProjection, EnteredSource, MountIntent,
    PublicationStartupError, PublishedSource, SourceChange, SourceDelta, SourceExecution,
    SourceGrant, SourceMount,
};
pub(super) use tree::remove_entry as recover_unlink;

use super::fs::{OwnedRoot, RootIdentity};
use super::{Generation, LaneId, LanePins};
use crate::model::Registration;
use rustix::fd::AsFd;
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::path::Path;

enum Contents {
    Empty,
    Preparing(Generation),
    Prepared(Generation, MirrorManifest),
    Evicting(Generation, eviction::Removal),
}

/// The broker's mutable staging tree during source preparation. The caller holds the exact
/// generation's exclusive pin, verified mutation intent and isolation from outside writers.
/// This type alone cannot authorize a build or prove the tree is protected during execution.
pub struct Mirror {
    lane: LaneId,
    root: OwnedRoot,
    contents: Contents,
    inventory: tree::Inventory,
    previous: Option<(Generation, MirrorManifest)>,
    journal: Option<ownership::StageJournal>,
}

impl Mirror {
    /// Create a new tree under the broker's exclusive parent. Never adopt an existing entry.
    pub fn create(
        pins: &mut LanePins,
        owner: (&Generation, &Registration),
        parent: impl AsFd,
        name: &OsStr,
    ) -> Result<Self> {
        let (generation, registration) = owner;
        pins.available_stage(generation, registration)
            .map_err(pin_error)?;
        let name = ownership::claim_root(pins, &parent, name)?;
        let mut mirror = Self::create_unclaimed(generation.lane().clone(), parent, &name)?;
        pins.bind_object("stage", mirror.root.identity)
            .map_err(ownership::errno)?;
        let claim = pins
            .available_stage(generation, registration)
            .map_err(pin_error)?;
        *claim = Some(mirror.root.identity);
        mirror.journal = pins.journal();
        Ok(mirror)
    }

    fn create_unclaimed(lane: LaneId, parent: impl AsFd, name: &OsStr) -> Result<Self> {
        Ok(Self {
            lane,
            root: OwnedRoot::create(parent, name)?,
            contents: Contents::Empty,
            inventory: tree::Inventory::new(),
            previous: None,
            journal: None,
        })
    }

    pub fn root_identity(&self) -> RootIdentity {
        self.root.identity
    }

    /// Reconcile the snapshot against the previously verified tree. Keep identical entries
    /// untouched. A failed update invalidates the generation and leaves recovery to the broker.
    pub fn prepare(
        &mut self,
        generation: &Generation,
        snapshot: &Snapshot<'_>,
    ) -> fast_gate_diag::Result<()> {
        for path in snapshot.manifest().entries.keys() {
            manifest::require_utf8(path)?;
        }
        self.prepare_with(generation, snapshot, |_| Ok(()))
            .map_err(|error| {
                crate::store::io(
                    Path::new(&self.root.name),
                    "prepared as a lane source",
                    &error.into(),
                )
            })
    }

    fn prepare_with(
        &mut self,
        generation: &Generation,
        snapshot: &Snapshot<'_>,
        before_finish: impl FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        if generation.lane() != &self.lane {
            return Err(Errno::STALE);
        }
        let (previous, old) = match &self.contents {
            Contents::Empty => (None, MirrorManifest::empty()),
            Contents::Prepared(previous, old) if generation.follows(previous) => {
                (Some(previous.clone()), old.clone())
            }
            _ => return Err(Errno::STALE),
        };
        self.contents = Contents::Preparing(generation.clone());
        self.root.verify_name()?;
        tree::verify(&self.root.fd, &old, &self.inventory)?;
        self.reconcile_claimed(generation, &old, snapshot, before_finish)?;
        tree::verify(&self.root.fd, snapshot.manifest(), &self.inventory)?;
        self.root.verify_name()?;
        self.bind_children(generation)?;
        self.contents = Contents::Prepared(generation.clone(), snapshot.manifest().clone());
        self.previous = previous.map(|generation| (generation, old));
        Ok(())
    }

    /// Verify the staging tree under the pin before sending its manifest to a protected provider.
    pub fn verify(&self, generation: &Generation) -> Result<&MirrorManifest> {
        let Contents::Prepared(prepared, manifest) = &self.contents else {
            return Err(Errno::STALE);
        };
        if prepared != generation {
            return Err(Errno::STALE);
        }
        self.root.verify_name()?;
        tree::verify(&self.root.fd, manifest, &self.inventory)?;
        self.root.verify_name()?;
        Ok(manifest)
    }
}

fn pin_error(error: super::PinError) -> Errno {
    match error {
        super::PinError::Busy => Errno::BUSY,
        _ => Errno::STALE,
    }
}

#[cfg(test)]
pub(super) mod tests;
