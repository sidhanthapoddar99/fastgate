//! The interface on a platform whose backend is not built yet. The backend set is empty there, so
//! no method can be reached on a value; the functions that need no backend answer that nothing can
//! be told. A record that names a unit then keeps its room, because an unknown presence occupies.

use super::handle::{Handle, Membership, Presence, Swept};
use super::{Backend, Reopened};
use fastgate_base::process::Identity;
use std::path::Path;

impl Backend {
    pub fn membership(&self, handle: &Handle, who: &Identity) -> Membership {
        let _ = (handle, who);
        match *self {}
    }

    pub fn presence(&self, handle: &Handle, supervisor: Option<&Identity>) -> Presence {
        let _ = (handle, supervisor);
        match *self {}
    }

    pub fn presence_in(
        &self,
        handle: &Handle,
        supervisor: Option<&Identity>,
        ledger: Option<&Path>,
    ) -> Presence {
        let _ = (handle, supervisor, ledger);
        match *self {}
    }

    pub fn current(&self) -> Result<Option<Handle>, String> {
        match *self {}
    }

    pub fn reopen(&self, handle: &Handle) -> Result<Reopened, String> {
        let _ = handle;
        match *self {}
    }

    pub fn sweep(
        &self,
        handle: &Handle,
        supervisor: &Identity,
        ledger: Option<&Path>,
    ) -> Result<Swept, String> {
        let _ = (handle, supervisor, ledger);
        match *self {}
    }

    pub fn sweepable(&self, handle: &Handle, supervisor: &Identity) -> Result<(), String> {
        let _ = (handle, supervisor);
        match *self {}
    }

    /// The backend that names `handle`. None is built on this platform yet.
    pub fn naming(handle: &Handle) -> Result<Backend, String> {
        let _ = handle;
        Err(NOT_BUILT.into())
    }
}

/// Why nothing about a unit can be told on this platform.
pub(super) const NOT_BUILT: &str = "no isolation backend is built for this platform yet";

/// Proving a supervisor dead, which a sweep needs.
pub mod sweep {
    use fastgate_base::process::Identity;

    /// No backend sweeps on this platform yet, so no death is proved for a sweep.
    pub fn proved_dead(who: &Identity) -> Result<bool, String> {
        let _ = who;
        Err(super::NOT_BUILT.into())
    }
}
