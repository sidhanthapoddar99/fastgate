//! Materialize an explicit source snapshot under an owned directory before protected publication.

mod digest;
mod eviction;
mod freshness;
mod manifest;
mod publication;
mod tree;

pub use manifest::{MirrorManifest, Snapshot, Source};
pub use publication::{
    CacheSourceUse, CachedSource, EnteredSource, MountIntent, PublicationStartupError,
    PublishedSource, SourceChange, SourceDelta, SourceGrant, SourceMount,
};

use super::fs::{OwnedRoot, RootIdentity};
use super::{Generation, LaneId};
use rustix::fd::AsFd;
use rustix::io::{Errno, Result};
use std::ffi::OsStr;

enum Contents {
    Empty,
    Prepared(Generation, MirrorManifest, tree::Inventory),
    Invalid,
}

/// The broker's mutable staging tree during source preparation. The caller holds the exact
/// generation's exclusive pin, verified mutation intent and isolation from outside writers.
/// This type alone cannot authorize a build or prove the tree is protected during execution.
pub struct Mirror {
    lane: LaneId,
    root: OwnedRoot,
    contents: Contents,
    previous: Option<(Generation, MirrorManifest)>,
}

impl Mirror {
    /// Create a new tree under the broker's exclusive parent. Never adopt an existing entry.
    pub fn create(lane: LaneId, parent: impl AsFd, name: &OsStr) -> Result<Self> {
        Ok(Self {
            lane,
            root: OwnedRoot::create(parent, name)?,
            contents: Contents::Empty,
            previous: None,
        })
    }

    pub fn root_identity(&self) -> RootIdentity {
        self.root.identity
    }

    /// Reconcile the snapshot against the previously verified tree. Keep identical entries
    /// untouched. A failed update invalidates the generation and leaves recovery to the broker.
    pub fn prepare(&mut self, generation: &Generation, snapshot: &Snapshot<'_>) -> Result<()> {
        if generation.lane() != &self.lane {
            return Err(Errno::STALE);
        }
        if matches!(&self.contents, Contents::Prepared(previous, ..) if !generation.follows(previous))
        {
            return Err(Errno::STALE);
        }
        let (previous, old, mut inventory) =
            match std::mem::replace(&mut self.contents, Contents::Invalid) {
                Contents::Empty => (None, MirrorManifest::empty(), tree::Inventory::new()),
                Contents::Prepared(previous, old, inventory) => (Some(previous), old, inventory),
                Contents::Invalid => return Err(Errno::STALE),
            };
        self.root.verify_name()?;
        tree::verify(&self.root.fd, &old, &inventory)?;
        tree::reconcile(&self.root.fd, &old, snapshot, &mut inventory)?;
        tree::verify(&self.root.fd, snapshot.manifest(), &inventory)?;
        self.root.verify_name()?;
        self.contents =
            Contents::Prepared(generation.clone(), snapshot.manifest().clone(), inventory);
        self.previous = previous.map(|generation| (generation, old));
        Ok(())
    }

    /// Verify the staging tree under the pin before sending its manifest to a protected provider.
    pub fn verify(&self, generation: &Generation) -> Result<&MirrorManifest> {
        let Contents::Prepared(prepared, manifest, inventory) = &self.contents else {
            return Err(Errno::STALE);
        };
        if prepared != generation {
            return Err(Errno::STALE);
        }
        self.root.verify_name()?;
        tree::verify(&self.root.fd, manifest, inventory)?;
        self.root.verify_name()?;
        Ok(manifest)
    }
}

#[cfg(test)]
mod tests;
