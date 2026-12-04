//! Rust case cuts also depend on the producer that established their inventory.

use super::{CheckedCut, TargetMark, validate};
use crate::{CutTarget, CutUnit};
use fastgate_cut::Expiry;
use fastgate_diag::Result;
use fastgate_passes::{Checkout, Store};
use fastgate_tree::{Digest, Facts};
use fastgate_walk::Roots;

#[derive(Clone, Copy)]
pub(crate) enum CutKind {
    Generic,
    Rust,
    LandingRust,
    RuntimeRust { landing: bool },
}

impl CutKind {
    pub(super) fn is_landing(self) -> bool {
        matches!(
            self,
            Self::LandingRust | Self::RuntimeRust { landing: true }
        )
    }

    pub(super) fn checkout_bound(self) -> bool {
        !matches!(self, Self::Generic)
    }
}

/// Checks both the exact producer and the cases for this checkout. The producer's live
/// changed answers remain in the returned postings for the caller to interpret.
pub fn validate_rust_cut(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    weak: Digest,
    expiry: Expiry,
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    validate(
        store,
        checkout,
        roots,
        (TargetMark::Settled(weak), CutKind::Rust),
        expiry,
        workers,
        facts,
    )
}

/// Checks a landing's cases and producer under the stricter operational-lane policy.
pub fn validate_landing_rust_cut(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    weak: Digest,
    expiry: Expiry,
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    validate(
        store,
        checkout,
        roots,
        (TargetMark::Settled(weak), CutKind::LandingRust),
        expiry,
        workers,
        facts,
    )
}

/// Checks checkout-bound Rust runtime passes. Cargo and discovery must run before credit:
/// this column carries no common producer or rebuild questions.
pub fn validate_runtime_rust_cut(
    store: &Store,
    checkout: &Checkout,
    roots: &Roots,
    weak: Digest,
    (expiry, landing): (Expiry, bool),
    workers: usize,
    facts: impl FnMut(CutUnit) -> Option<Facts>,
) -> Result<Option<CheckedCut>> {
    validate(
        store,
        checkout,
        roots,
        (TargetMark::Settled(weak), CutKind::RuntimeRust { landing }),
        expiry,
        workers,
        facts,
    )
}

/// Only one exact, fully posted fold may establish the Rust inventory.
pub(super) struct Common {
    pub(super) row: u32,
    pub(super) unit: CutUnit,
    pub(super) labels: usize,
}

impl Common {
    pub(super) fn read(target: &CutTarget<'_>) -> Option<Self> {
        let mut labels = target.common_labels();
        let first = labels.next()?;
        let row = target.label_row(first)?;
        let unit = target.unit(row)?;
        let mut count = 0;
        for global in std::iter::once(first).chain(labels) {
            if target.label_row(global)? != row || target.label(global)?.ordinal as usize != count {
                return None;
            }
            count += 1;
        }
        Some(Self {
            row,
            unit,
            labels: count,
        })
    }
}
