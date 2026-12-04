//! Confirm the exact omitted case evidence while the target attempt is still active.

use super::Attempt;
use crate::{
    CheckedCut, CutUnit,
    batch::{CutKind, validate_own_cut},
};
use fastgate_cut::Expiry;
use fastgate_tree::Facts;
use fastgate_walk::Roots;

impl Attempt<'_> {
    /// Checks this attempt's target without exempting any other pending work or negative marks.
    pub fn validate_cut(
        &self,
        roots: &Roots,
        expiry: Expiry,
        workers: usize,
        facts: impl FnMut(CutUnit) -> Option<Facts>,
    ) -> fastgate_diag::Result<Option<CheckedCut>> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(None);
        };
        validate_own_cut(
            self.store,
            self.checkout,
            roots,
            (pending, CutKind::Generic),
            expiry,
            workers,
            facts,
        )
    }

    /// Checks a Rust subset and its exact producer while holding this target's pending mark.
    pub fn validate_rust_cut(
        &self,
        roots: &Roots,
        (expiry, landing): (Expiry, bool),
        workers: usize,
        facts: impl FnMut(CutUnit) -> Option<Facts>,
    ) -> fastgate_diag::Result<Option<CheckedCut>> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(None);
        };
        let kind = if landing {
            CutKind::LandingRust
        } else {
            CutKind::Rust
        };
        validate_own_cut(
            self.store,
            self.checkout,
            roots,
            (pending, kind),
            expiry,
            workers,
            facts,
        )
    }
}
