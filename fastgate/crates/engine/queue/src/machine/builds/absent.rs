//! Owned native build targets on a platform with no RAM-backed folder the queue can prove and no
//! cgroup to charge one to. No such cache is ever made here, so none is idle to reclaim.

#[path = "budget.rs"]
mod budget;

pub use budget::{
    Budget, FolderUse, Freed, Holding, Inventory, PlacementSummary, Usage, UsagePart,
};

use crate::store::Store;
use std::io;

/// Why this platform offers no RAM cache, for every report that would describe one.
pub const NOT_OFFERED: Option<&str> = Some("RAM cache placement is unavailable on this platform");

pub fn recorded_sizes(_: &Store, _: Option<&std::path::Path>) -> io::Result<(u64, Option<u64>)> {
    Ok((0, None))
}

pub fn usage(_: &Store) -> io::Result<Usage> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        NOT_OFFERED.unwrap_or_default(),
    ))
}

/// No RAM cache is offered here, so there is nothing to take stock of.
pub fn inventory(store: Option<&Store>) -> io::Result<Inventory> {
    let _ = store;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        NOT_OFFERED.unwrap_or_default(),
    ))
}

/// No RAM cache is offered here, so it is given no room.
pub fn memory_room(
    store: Option<&Store>,
    limits: fastgate_schedule::Limits,
    machine: &fastgate_schedule::model::Machine,
) -> fastgate_diag::Result<u64> {
    let _ = (store, limits, machine);
    Ok(0)
}

#[derive(Clone, Copy, Debug)]
pub enum Stage {}

pub fn clear_idle(_: &Store, _: u64, stage: Stage) -> io::Result<u64> {
    match stage {}
}

pub mod alarm {
    use super::{Stage, Store};
    use std::path::Path;

    pub fn is_program(_: &std::ffi::OsStr) -> bool {
        false
    }
    pub fn due(_: &Path, _: bool) -> bool {
        false
    }
    pub fn expire(
        _: &Store,
        _: &Path,
        _: Option<std::time::Duration>,
        stage: Stage,
        _: bool,
    ) -> std::io::Result<u64> {
        match stage {}
    }
}

/// No RAM cache exists on this platform, so admission can free none.
pub(crate) fn idle_bytes(_store: &Store) -> u64 {
    0
}

pub(crate) fn idle_for_admission(
    _: &Store,
    _: u64,
    _: Option<&std::path::Path>,
    _: Option<Stage>,
    _: &mut std::sync::Weak<()>,
) -> bool {
    false
}

/// A RAM cache, which no lease here can open.
pub enum Cache {}

impl Cache {
    pub fn with_expiry(self, _: &std::path::Path, _: Option<std::time::Duration>) -> Self {
        match self {}
    }

    pub fn saved_bytes(&self) -> u64 {
        match *self {}
    }
    pub fn placement_report(&self) -> (Vec<String>, u64, u64) {
        match *self {}
    }

    pub fn placement_summary(&self) -> PlacementSummary {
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
    /// No RAM cache is offered here, so none opens.
    pub fn ram_cache(&self, budget: u64, grant: u64) -> Result<Cache, String> {
        let _ = (budget, grant);
        Err(NOT_OFFERED.unwrap_or_default().to_owned())
    }
}

impl crate::Lease {
    pub fn finished_notes(&self) -> Option<std::path::PathBuf> {
        None
    }
}

pub fn clear_home(_: &Store, _: &std::path::Path, stage: Stage) -> io::Result<u64> {
    match stage {}
}

pub fn shutdown_unit() -> Option<&'static str> {
    None
}

pub fn clear_usage(_: &Store, _: u64, stage: Stage) -> io::Result<Freed> {
    match stage {}
}

pub enum RecipeFolder {}

impl RecipeFolder {
    pub fn directory(&self) -> &std::path::Path {
        match *self {}
    }
    pub fn with_expiry(self, _: &std::path::Path, _: Option<std::time::Duration>) -> Self {
        match self {}
    }
    pub fn capacity(&self) -> u64 {
        match *self {}
    }
    pub fn finish(self, _: bool) -> io::Result<FolderUse> {
        match self {}
    }
}

impl crate::Lease {
    pub fn recipe_measurement(&self, _: &std::path::Path) -> io::Result<(u64, u64)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn recipe_folder(
        &self,
        _: &str,
        _: &std::path::Path,
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<RecipeFolder, String> {
        Err(NOT_OFFERED.unwrap_or_default().to_owned())
    }
}
