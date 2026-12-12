//! The filesystems a run writes to and the free-space floor each must keep, as a ticket records
//! them. The queue reads the free space; here the policy is only data.

use fastgate_base::amount::Amount;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DiskPolicy {
    floor: Amount,
    paths: BTreeSet<PathBuf>,
}

impl DiskPolicy {
    /// The floor `floor` on each of `paths`, which the caller has made absolute.
    pub fn new(floor: Amount, paths: BTreeSet<PathBuf>) -> Self {
        Self { floor, paths }
    }

    /// The free space each filesystem must keep.
    pub fn floor(&self) -> Amount {
        self.floor
    }

    /// The absolute paths whose filesystems the run writes to.
    pub fn paths(&self) -> &BTreeSet<PathBuf> {
        &self.paths
    }

    /// Whether this policy holds the same floor over every path `requested` names.
    pub fn covers(&self, requested: &Self) -> bool {
        self.floor == requested.floor && requested.paths.is_subset(&self.paths)
    }
}
