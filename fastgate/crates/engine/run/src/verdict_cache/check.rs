//! The check on reuse itself: now and then a run starts a target although a stored pass matches,
//! and compares the two. A pass that does not hold is deleted, and the run says so.

use super::{Pending, Run, VerdictPass};
use crate::session::TargetReport;
use crate::verdict::TargetStatus;
use fastgate_cache::Unkeyable;
use fastgate_cache::ordinary::{Distrust, SampleRate, Why};
use fastgate_diag::{Diagnostic, codes::run as code};

/// Which matching passes a run checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Checks {
    /// One of them all at most, drawn by chance at the first decision that finds any.
    One(SampleRate),
    /// Nobody draws any more, in this process or because the run's starter did.
    Drawn,
    Every,
}

impl Checks {
    /// The place of the pass to check among `matches`.
    pub(super) fn draw(&mut self, matches: usize) -> Option<usize> {
        let Self::One(rate) = *self else {
            return None;
        };
        if matches > 0 {
            *self = Self::Drawn;
        }
        rate.draw(matches)
    }

    /// How often a lookup turns a match into a check.
    pub(super) fn rate(self, drawn: bool) -> SampleRate {
        match self {
            Self::Every => SampleRate::ALWAYS,
            _ if drawn => SampleRate::ALWAYS,
            _ => SampleRate::NEVER,
        }
    }
}

impl Run<'_> {
    /// Compares the fresh run of `target` with the stored pass it checks, `pass` being what the run
    /// proves and `unchanged` whether its files stayed as they were. Returns why nothing is stored, or `None` when the stored pass held.
    pub(super) fn check(
        &mut self,
        target: &TargetReport,
        pending: &Pending,
        (pass, unchanged): (Option<&VerdictPass>, bool),
    ) -> Option<&'static str> {
        let stored = pending.choice.sampled.as_ref()?;
        if target.status == TargetStatus::NotRun {
            return Some("the check of the stored pass could not end, so no pass is stored");
        }
        let held = pass.is_some_and(|now| {
            now.counts.passed == stored.counts.passed
                && now.counts.skipped == stored.counts.skipped
                && now.cases.same(&stored.cases)
        });
        if let Some(ledger) = self.shadow.as_mut() {
            ledger.compared(&target.name, held);
        }
        if held {
            return None;
        }
        // Files that moved during the run leave it open whether the pass was wrong.
        let why = match unchanged {
            true => Why::Disagreed {
                text: DISAGREED,
                run: self.invocation,
            },
            false => Why::Moved,
        };
        let done = self.take_back(&target.name, why);
        let (said, why) = told(&done, unchanged);
        let found = match target.status {
            TargetStatus::Passed => "other cases ran",
            _ => "it failed",
        };
        self.wrong.push(Diagnostic::warning(
            &code::STORED_PASS_WRONG,
            format!(
                "`{}` ran fresh to check its stored pass from run {}, and {found}. {said}",
                target.name, stored.origin
            ),
        ));
        Some(why)
    }
}

const DISAGREED: &str = "a fresh run disagreed with the stored pass";

/// What became of the stored passes, for the person and for the target's note.
fn told(done: &Result<Distrust, Unkeyable>, unchanged: bool) -> (&'static str, &'static str) {
    match done {
        Ok(Distrust::Dropped) if !unchanged => (
            "The files changed during the run, so nobody knows whether the stored pass was \
             right. fastgate deleted every stored pass of the target",
            "the check failed while files changed, so the stored passes were deleted",
        ),
        Ok(Distrust::Dropped) => (
            "The stored pass was wrong, so fastgate deleted every stored pass of the target",
            "the check disagreed, so the stored passes were deleted",
        ),
        Ok(Distrust::Off) => (
            "The stored pass was wrong for the second time within 30 days, so the target reuses no pass for 30 days",
            "the check disagreed again, so reuse is disabled for 30 days",
        ),
        Err(_) => (
            "The stored pass could not be deleted. Run with `--no-cache` until the cache folder can be \
             written",
            "the check disagreed, and the stored pass could not be deleted",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_draws_once_whatever_it_finds_later() {
        let mut checks = Checks::One(SampleRate::ALWAYS);
        assert_eq!(checks.draw(0), None);
        assert!(checks.draw(3).is_some_and(|at| at < 3));
        assert_eq!(checks.draw(3), None);
        let mut unlucky = Checks::One(SampleRate::NEVER);
        assert_eq!(unlucky.draw(3), None);
        assert_eq!(unlucky, Checks::Drawn);
    }
}
