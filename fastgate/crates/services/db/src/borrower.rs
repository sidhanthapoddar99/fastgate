//! The broker reads queue proof. Its caller owns queue maintenance.

use fastgate_base::RunId;
use fastgate_queue::{Store, TreeState};

/// Maintenance requested by the broker for one borrower.
pub enum BorrowerAction<'a> {
    /// Settle the exact retained tree before the broker checks its proof.
    Prepare(&'a RunId),
    /// Release the witness after the broker durably removes the cleanup record.
    Cleaned(&'a RunId),
}

pub type BorrowerMaintenance = fn(&Store, BorrowerAction<'_>) -> fastgate_diag::Result<()>;

/// The queue to consult for borrower proof, with caller-owned maintenance.
#[derive(Clone, Copy)]
pub struct Borrowers<'a> {
    pub(crate) store: &'a Store,
    pub(crate) funding: Option<&'a fastgate_queue::Lease>,
    maintain: BorrowerMaintenance,
    /// A run that still holds its lease, while nothing in it borrows any more.
    returned: Option<&'a RunId>,
}

impl<'a> Borrowers<'a> {
    pub fn new(store: &'a Store, maintain: BorrowerMaintenance) -> Self {
        Self {
            store,
            maintain,
            returned: None,
            funding: None,
        }
    }

    /// The same queue, for the caller that ended every borrower in `run` itself and goes on.
    pub(crate) fn returned(self, run: &'a RunId) -> Self {
        Self {
            returned: Some(run),
            ..self
        }
    }

    pub(crate) fn proof(self, run: &RunId) -> TreeState {
        if self.returned == Some(run) {
            return TreeState::Exited;
        }
        tree(Some(self.store), run)
    }

    pub(crate) fn prepare(self, run: &RunId) -> TreeState {
        if (self.maintain)(self.store, BorrowerAction::Prepare(run)).is_err() {
            return TreeState::Unknown;
        }
        self.proof(run)
    }

    pub(crate) fn cleaned(self, run: &RunId) -> fastgate_diag::Result<()> {
        if self.returned == Some(run) {
            return Ok(());
        }
        (self.maintain)(self.store, BorrowerAction::Cleaned(run))
    }
}

pub(crate) fn tree(store: Option<&Store>, run: &RunId) -> TreeState {
    store
        .and_then(|store| store.tree(run).ok())
        .unwrap_or(TreeState::Unknown)
}
