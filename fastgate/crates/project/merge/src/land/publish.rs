//! The landing itself, after a green gate: the receiving branch moves by one ref transaction, and
//! the checkout that holds it follows.

use super::{Landing, behind_message, unknown};
use crate::bound::Held;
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
        let found = self.found().clone();
        let receiving = owner::holder(&found.main, &found.into).map_err(refused)?;
        let held = match &receiving {
            Some(checkout) => Some(
                self.lock(checkout)
                    .map_err(|why| self.wait_stop(stage, why))?,
            ),
            None => None,
        };
        if self.driver.interrupted() {
            return Err(Stop::Interrupted { stage });
        }
        // After the last wait, so history replaced while it waited is refused.
        git::require_real_history(&found.main, &found.common).map_err(refused)?;
        self.keeps_both().map_err(refused)?;
        let moves = (self.base().to_owned(), self.candidate().to_owned());
        let moves = (moves.0.as_str(), moves.1.as_str());
        if let Some(checkout) = &receiving {
            follow::ready(&found.main, checkout, &found.into, moves, Untracked::Allow)
                .map_err(refused)?;
        }
        let checked = self.locks().map_err(refused)?;
        held.as_ref().map_or(Ok(()), Held::check).map_err(refused)?;
        let held_lock = held.as_ref().map(|held| &held.lock);
        let locks: Vec<&FileLock> = checked.into_iter().chain(held_lock).collect();
        self.publish(stage, moves, &locks)?;
        self.report.landed = Some(moves.1.to_owned());
        // From here the landing stands: what follows reports, and never refuses.
        let locks: Vec<&FileLock> = self.writers().into_iter().chain(held_lock).collect();
        let (now, followed) = self.catch_up(receiving, moves, (&locks, held.as_ref()));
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
    /// checkout that took the branch while it moved was never checked, one that the merge saw and
    /// that git no longer lists may still hold the old files, and one whose holder or locks cannot
    /// be shown again is in doubt: each is left for a person, with no command to finish.
    fn catch_up(
        &self,
        receiving: Option<PathBuf>,
        moves: (&str, &str),
        writers: (&[&FileLock], Option<&Held>),
    ) -> (Option<PathBuf>, Result<(), Stop>) {
        let found = self.found();
        let now = owner::holder(&found.main, &found.into);
        let shown = now.as_ref().ok().cloned().flatten();
        let followed = self.follow_in(receiving, now, moves, writers);
        let followed = followed.map_err(|(checkout, behind)| Stop::Pending {
            why: behind_message(&found.into, moves.1, &checkout, &behind),
            finish: behind.finish,
            checkout,
        });
        (shown, followed)
    }

    /// The files of the checkout that held the receiving branch before it moved, `receiving`, and
    /// of the one that holds it `now`, or the checkout left behind and why.
    fn follow_in(
        &self,
        receiving: Option<PathBuf>,
        now: fastgate_diag::Result<Option<PathBuf>>,
        moves: (&str, &str),
        (locks, held): (&[&FileLock], Option<&Held>),
    ) -> Result<(), (PathBuf, Behind)> {
        let (main, into) = (&self.found().main, &self.found().into);
        match (receiving, now) {
            (None, Ok(None)) => Ok(()),
            (Some(was), Ok(Some(now))) if was == now => {
                let bound = self.still_bound(held);
                bound.map_err(|why| (now.clone(), doubt(why.cause)))?;
                follow::follow(main, &now, into, moves, Untracked::Allow, locks)
                    .map_err(|behind| (now, behind))
            }
            (_, Ok(Some(now))) => {
                let behind = follow::untouched(main, &now, into, moves);
                Err((now, behind))
            }
            (Some(was), Ok(None)) => {
                let why = format!("{} held `{into}` and git no longer lists it", was.display());
                Err((was, doubt(why)))
            }
            (was, Err(why)) => {
                let why = format!(
                    "which checkout holds `{into}` now could not be told: {}",
                    why.cause
                );
                Err((was.unwrap_or_else(|| main.clone()), doubt(why)))
            }
        }
    }

    /// Whether the repository, its history, the lease and the receiving checkout's lock are
    /// still the ones the landing took, once the branch moved.
    fn still_bound(&self, held: Option<&Held>) -> fastgate_diag::Result<()> {
        let found = self.found();
        self.locks()?;
        held.map_or(Ok(()), Held::check)?;
        git::require_real_history(&found.main, &found.common)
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

/// A checkout's files left as they are because the landing cannot show what holds them.
fn doubt(why: String) -> Behind {
    Behind {
        why: refuse(&code::MERGE_CHECKOUT_PENDING, why),
        finish: None,
    }
}
