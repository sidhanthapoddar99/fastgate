//! Owned native build targets on a platform with no RAM-backed folder the queue can prove and no
//! cgroup to charge one to. No such cache is ever made here, so none is idle to reclaim.

#[path = "budget.rs"]
mod budget;

pub use budget::Budget;

use crate::store::Store;

/// No RAM build cache exists on this platform, so admission can free none.
pub(crate) fn idle_for_admission(store: &Store, needed: u64) -> bool {
    let _ = (store, needed);
    false
}
