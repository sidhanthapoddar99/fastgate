//! The landing itself, after a green gate: the receiving branch moves by one ref transaction, and
//! the checkout that holds it follows.

use super::{Landing, behind_message, unknown};
use crate::follow::{self, Behind};
use crate::git::{self, Swap};
use crate::owner::{self, Untracked};
use crate::resolve::refuse;
use crate::{Stage, Stop};
use fastgate_base::fs::flock::FileLock;
use fastgate_diag::codes::git as code;
use std::path::PathBuf;

impl Landing<'_> {
    /// Moves the receiving branch to the gated commit in one ref transaction, which also checks
    /// that the branch to land still holds that commit. The checkout that holds the receiving
    /// branch is locked and checked before, and its files follow after.
    pub(super) fn land(&mut self, stage: Stage) -> Result<(), Stop> {
        let refused = |why| Stop::Refused { stage, why };
        self.keeps_both().map_err(refused)?;
        let found = self.found().clone();
        git::require_real_history(&found.main, &found.common).map_err(refused)?;
        let receiving = owner::holder(&found.main, &found.into).map_err(refused)?;
        let held = match &receiving {
            Some(checkout) => Some(self.lock(checkout).map_err(refused)?),
            None => None,
        };
        if self.driver.interrupted() {
            return Err(Stop::Interrupted { stage });
        }
        let moves = (self.base().to_owned(), self.candidate().to_owned());
        let moves = (moves.0.as_str(), moves.1.as_str());
        if let Some(checkout) = &receiving {
            follow::ready(&found.main, checkout, &found.into, moves, Untracked::Allow)
                .map_err(refused)?;
        }
        let checked = self.locks().map_err(refused)?;
        let locks: Vec<&FileLock> = checked.into_iter().chain(held.as_ref()).collect();
        self.publish(stage, moves, &locks)?;
        self.report.landed = Some(moves.1.to_owned());
        // From here the landing stands: what follows reports, and never refuses.
        let locks: Vec<&FileLock> = self.writers().into_iter().chain(held.as_ref()).collect();
        let (now, followed) = self.catch_up(receiving, moves, &locks);
        self.report.into_checkout = now;
        followed
    }

    /// The landing itself: the receiving branch moves from `old` to `new` while the branch to land
    /// still holds `new`. From here the landed commit stands, whatever follows.
    fn publish(
        &self,
        stage: Stage,
        (old, new): (&str, &str),
        locks: &[&FileLock],
    ) -> Result<(), Stop> {
        let found = self.found().clone();
        let into_ref = format!("refs/heads/{}", found.into);
        let branch_ref = format!("refs/heads/{}", self.request.branch);
        let verify = [(branch_ref.as_str(), new)];
        let swap = git::transaction(&found.main, &verify, (&into_ref, new, old), locks);
        let refused = |why| Stop::Refused { stage, why };
        match swap.map_err(refused)? {
            Swap::Done => {}
            Swap::Stale => return Err(refused(moved(&found.into))),
            Swap::Failed(why) => return Err(refused(why)),
            Swap::Unknown(at) => {
                return Err(Stop::Unknown {
                    why: unknown(&found.into, at.as_deref()),
                });
            }
        }
        Ok(())
    }

    /// Moves the files of the checkout that holds the receiving branch, and names that checkout. A
    /// checkout that took the branch while it moved was never checked, so its files are left for a
    /// person.
    fn catch_up(
        &self,
        receiving: Option<PathBuf>,
        moves: (&str, &str),
        locks: &[&FileLock],
    ) -> (Option<PathBuf>, Result<(), Stop>) {
        let found = self.found();
        match owner::holder(&found.main, &found.into) {
            Ok(now) => (now.clone(), self.follow_in(receiving, now, moves, locks)),
            Err(why) => {
                let checkout = receiving.unwrap_or_else(|| found.main.clone());
                let behind = Behind {
                    why: refuse(
                        &code::MERGE_CHECKOUT_PENDING,
                        format!(
                            "which checkout holds `{}` now could not be told: {}",
                            found.into, why.cause
                        ),
                    ),
                    finish: None,
                };
                let why = behind_message(&found.into, moves.1, &checkout, &behind);
                (
                    None,
                    Err(Stop::Pending {
                        checkout,
                        why,
                        finish: None,
                    }),
                )
            }
        }
    }

    fn follow_in(
        &self,
        receiving: Option<PathBuf>,
        now: Option<PathBuf>,
        (old, new): (&str, &str),
        locks: &[&FileLock],
    ) -> Result<(), Stop> {
        let found = self.found();
        let pending = |checkout: PathBuf, behind: Behind| Stop::Pending {
            why: behind_message(&found.into, new, &checkout, &behind),
            finish: behind.finish,
            checkout,
        };
        match (receiving, now) {
            (_, None) => Ok(()),
            (Some(held), Some(now)) if held == now => follow::follow(
                &found.main,
                &now,
                &found.into,
                (old, new),
                Untracked::Allow,
                locks,
            )
            .map_err(|behind| pending(now, behind)),
            (_, Some(now)) => {
                let behind = follow::untouched(&found.main, &now, &found.into, (old, new));
                Err(pending(now, behind))
            }
        }
    }

    /// Refuses a commit to land that lost the receiving branch's commit or the branch's tip as
    /// the merge found them, which a version command that rewrote history could cause.
    fn keeps_both(&self) -> fastgate_diag::Result<()> {
        let (found, candidate) = (self.found(), self.candidate());
        let tip = self.tip.as_deref().expect("the merge stage read the tip");
        for (kept, name) in [(self.base(), &found.into), (tip, &self.request.branch)] {
            if !git::contains(&found.main, candidate, kept)? {
                return Err(refuse(
                    &code::MERGE_TARGET_MOVED,
                    format!(
                        "the commit to land no longer contains `{name}` as the merge found it, so nothing landed; run the merge again"
                    ),
                ));
            }
        }
        Ok(())
    }
}

pub(super) fn moved(into: &str) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_TARGET_MOVED,
        format!(
            "{into} moved while the merge ran and kept its new commit; run the merge again, and its gate reuses every pass the new commit did not touch"
        ),
    )
}
