//! Owned native build targets on a platform with no RAM-backed folder the queue can prove and no
//! cgroup to charge one to. No such cache is ever made here, so none is idle to reclaim.

#[path = "budget.rs"]
mod budget;

pub use budget::{Budget, Holding, Inventory};

use crate::store::Store;
use std::io;

/// Why this platform offers no RAM build cache, for every report that would describe one.
pub const NOT_OFFERED: Option<&str> = Some("RAM build placement is unavailable on this platform");

/// No RAM build cache is offered here, so there is nothing to take stock of.
pub fn inventory(store: Option<&Store>) -> io::Result<Inventory> {
    let _ = store;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        NOT_OFFERED.unwrap_or_default(),
    ))
}

/// No RAM build cache is offered here, so it is given no room.
pub fn memory_room(
    store: Option<&Store>,
    limits: fastgate_schedule::Limits,
    machine: &fastgate_schedule::model::Machine,
) -> fastgate_diag::Result<u64> {
    let _ = (store, limits, machine);
    Ok(0)
}

/// No RAM build cache exists on this platform, so admission can free none.
pub(crate) fn idle_bytes(_store: &Store) -> u64 {
    0
}

pub(crate) fn idle_for_admission(_: &Store, _: u64, _: Option<&std::path::Path>) -> bool {
    false
}

/// A RAM build cache, which no lease here can open.
pub enum Cache {}

impl Cache {
    pub fn saved_bytes(&self) -> u64 {
        match *self {}
    }
    pub fn placement_report(&self) -> (Vec<String>, u64, u64) {
        match *self {}
    }
    pub fn directory(&self) -> &std::path::Path {
        match *self {}
    }

    pub fn growth(&self) -> u64 {
        match *self {}
    }

    pub fn complete(&self, _passed: bool) -> io::Result<()> {
        match *self {}
    }
}

impl crate::Lease {
    /// No RAM build cache is offered here, so none opens.
    pub fn ram_builds(&self, budget: u64, grant: u64) -> Result<Cache, String> {
        let _ = (budget, grant);
        Err(NOT_OFFERED.unwrap_or_default().to_owned())
    }
}

impl crate::Lease {
    pub fn finished_notes(&self) -> Option<std::path::PathBuf> {
        None
    }
}

pub fn disarm() {}

pub fn shutdown_unit() -> Option<&'static str> {
    None
}
