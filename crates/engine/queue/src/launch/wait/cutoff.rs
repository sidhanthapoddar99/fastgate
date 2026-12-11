//! Give an observed payload a work cutoff and a separate, bounded retirement window.

use super::{Finished, MonotonicDeadline, ReceiptOwner, Started};
use crate::launch::Interrupt;
use std::cell::Cell;
use std::path::Path;
use std::time::Duration;

/// Allows the launcher's TERM/KILL grace periods and the slice's 10 s stop timeout.
const RETIREMENT: Duration = Duration::from_secs(30);

/// Bound retirement from an observed interrupt or launcher exit, even for distant work cutoffs.
pub(super) fn cap_retirement(proof: MonotonicDeadline) -> MonotonicDeadline {
    MonotonicDeadline::after(RETIREMENT).map_or(proof, |earlier| proof.min(earlier))
}

impl Started {
    /// The work cutoff and terminal interrupt bound this wait. A live launch enforces its own
    /// work cutoff because its descendants can still retire after an on-time payload exit.
    /// An unmet retirement deadline is FG8011 and leaves the charge unsettled.
    pub fn wait_observed_until(
        self,
        cutoff: MonotonicDeadline,
        interrupt: &Interrupt,
        observe: impl FnMut(&Path),
    ) -> fastgate_diag::Result<Finished> {
        let proof = Cell::new(MonotonicDeadline::from_stamp(
            cutoff.stamp().saturating_add(RETIREMENT),
        ));
        let launcher_enforces_cutoff = self.startup.memory.live_cutoff() == Some(cutoff);
        let deadline = || {
            if interrupt.requested() {
                proof.set(cap_retirement(proof.get()));
            }
            Some(proof.get())
        };
        self.wait_with(
            deadline,
            || interrupt.requested() || (!launcher_enforces_cutoff && cutoff.expired()),
            observe,
            ReceiptOwner::Observed,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_after_launcher_exit_keeps_the_earlier_bound() {
        let far = MonotonicDeadline::after(Duration::from_secs(3600)).expect("long hook");
        let near = MonotonicDeadline::after(Duration::from_secs(1)).expect("near cutoff");
        assert!(cap_retirement(far) < far);
        assert_eq!(cap_retirement(near), near);
    }
}
