//! Decide reuse and check the target's disable marker under the same cache lock.

use super::super::{Attempt, Results, checkout_id};
use super::record::Receipt;
use crate::declared::Stamps;
use crate::input::{InputStamp, Refusal, label, verify_input, verify_shared};
use crate::maintenance::{LockMode, with_ordinary};
use crate::probe::{self, Ended};
use fastgate_base::bounded_io::read_limit;
use fastgate_base::fs::regular;
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

pub enum Lookup<T = String> {
    Miss(String),
    Hit(T),
    Sample(T),
    Disabled,
}

/// Why a lookup that found no stored pass at all missed.
const NONE_STORED: &str = "no previous pass for this command, tools and environment";

/// Why a target reuses nothing after its stored passes were wrong twice.
pub(super) const REUSE_OFF: &str = "fresh runs of the target disagreed with its stored passes twice, \
                                    so it reuses none for 30 days";

impl<T> Lookup<T> {
    /// What a lookup finds when the store holds no pass under the key.
    pub fn none() -> Self {
        Self::Miss(NONE_STORED.into())
    }

    /// Why a stored pass that was found does not count, or `None` when none was found or it does.
    pub fn refused(&self) -> Option<&str> {
        match self {
            Self::Miss(why) if why != NONE_STORED => Some(why),
            _ => None,
        }
    }
}

/// The reuse decision and the attempt it binds while the target is enabled.
pub struct BoundLookup<T = String> {
    decision: Lookup<T>,
    attempt: Option<Attempt>,
    moved: bool,
    saved: Option<SystemTime>,
}

impl<T> BoundLookup<T> {
    /// When the pass of the decision was stored.
    pub fn saved(&self) -> Option<SystemTime> {
        self.saved
    }

    /// Whether the key has a pass that rests on a file beside it which was read and is another one
    /// now. A pass that could not be checked says nothing of the kind.
    pub fn moved(&self) -> bool {
        self.moved
    }

    pub fn into_attempt(self) -> Result<(Attempt, Lookup<T>), String> {
        match (self.attempt, self.decision) {
            (Some(attempt), decision) => Ok((attempt, decision)),
            (None, Lookup::Miss(why)) => Err(why),
            _ => Err(REUSE_OFF.into()),
        }
    }

    /// The decision alone, so a test can tell a disabled target from a miss.
    #[cfg(test)]
    pub(super) fn decision(self) -> Lookup<T> {
        self.decision
    }
}

impl Results {
    pub(super) fn bind_lookup<T>(
        &self,
        target: &str,
        candidate: Result<Receipt, Refusal>,
        decide: impl FnOnce(Receipt) -> Lookup<T>,
    ) -> BoundLookup<T> {
        let marker = self.disabled(target);
        let moved = candidate.as_ref().is_err_and(|refusal| refusal.differs);
        let saved = candidate.as_ref().ok().map(|receipt| receipt.saved);
        let refused = |decision| BoundLookup {
            decision,
            attempt: None,
            moved: false,
            saved: None,
        };
        let unread = |error: std::io::Error| {
            let why = format!("the store of passes could not be read: {error}");
            refused(Lookup::Miss(why))
        };
        // Whoever holds the store alone does it for a moment, and a refusal would cost the pass.
        let state = with_ordinary(&marker, LockMode::Shared, |locked_marker| {
            if disabled(locked_marker) {
                return match std::fs::symlink_metadata(locked_marker) {
                    Ok(_) => refused(Lookup::Disabled),
                    Err(error) => unread(error),
                };
            }
            let decision = match candidate {
                Ok(receipt) => decide(receipt),
                Err(refusal) => Lookup::Miss(refusal.why),
            };
            let attempt = Attempt {
                target: target.into(),
                marker: marker.clone(),
            };
            BoundLookup {
                decision,
                attempt: Some(attempt),
                moved,
                saved,
            }
        });
        state.unwrap_or_else(unread)
    }
}

pub(super) fn verified_receipt(
    receipt: Option<Receipt>,
    root: &Path,
    stamps: &Stamps,
) -> Result<Receipt, Refusal> {
    let mut receipt = receipt.ok_or(NONE_STORED)?;
    if receipt.artifact_checkout.as_ref().is_some_and(|producer| {
        fastgate_base::path::canonical(root)
            .ok()
            .is_none_or(|root| checkout_id(&root) != *producer)
    }) {
        return Err(
            "the recorded executables belong to a checkout that could not be matched".into(),
        );
    }
    verify_artifacts(root, stamps, std::mem::take(&mut receipt.artifacts))?;
    Ok(receipt)
}

/// Checks what the pass recorded beside its inventory. A compiled input is looked at once per
/// moment, whose stamps `stamps` holds, however many targets' passes name it.
pub(super) fn verify_artifacts(
    root: &Path,
    stamps: &Stamps,
    artifacts: Vec<InputStamp>,
) -> Result<(), Refusal> {
    verify_within(root, stamps, artifacts, read_limit(None))
}

/// As [`verify_artifacts`], with the time each file has to answer.
fn verify_within(
    root: &Path,
    stamps: &Stamps,
    artifacts: Vec<InputStamp>,
    limit: Duration,
) -> Result<(), Refusal> {
    if artifacts.is_empty() {
        return Ok(());
    }
    let silent = |input: &str| {
        let limit = limit.as_secs();
        format!("{input} could not be rechecked: the file system gave no answer in {limit} s")
    };
    let root = fastgate_base::path::canonical(root)
        .map_err(|error| format!("the input root could not be resolved ({error})"))?;
    let (compiled, own): (Vec<_>, Vec<_>) = artifacts
        .into_iter()
        .partition(|stamp| stamp.key().1.is_compiled());
    let compiled: Vec<_> = compiled
        .into_iter()
        .map(|stamp| {
            let (path, kind) = stamp.key();
            let cell = stamps.cell(&root, root.join(path), kind);
            if stamps.is_silent(&root, root.join(path), kind, &cell) {
                return Err(silent(&label(&stamp)));
            }
            Ok((stamp, cell))
        })
        .collect::<Result<_, String>>()?;
    let own = own.into_iter().map(|stamp| (stamp, None));
    let compiled = compiled
        .into_iter()
        .map(|(stamp, cell)| (stamp, Some(cell)));
    let inputs = Arc::new(own.chain(compiled).collect::<Vec<_>>());
    let place = root.clone();
    let differs = Arc::new(AtomicBool::new(false));
    let found = Arc::clone(&differs);
    let checked = probe::each(&inputs, limit, move |(stamp, cell), until| {
        let checked = match cell {
            None => verify_input(&place, stamp, until, SystemTime::now()),
            Some(cell) => verify_shared(&place, stamp, cell, until),
        };
        checked.map_err(|refusal| {
            found.fetch_or(refusal.differs, Ordering::Relaxed);
            refusal.why
        })
    });
    let why = checked.map_err(|ended| match ended {
        Ended::Refused(why) => why,
        Ended::Silent(None) => silent("the recorded artifacts"),
        Ended::Silent(Some(at)) => {
            let (stamp, shared) = &inputs[at];
            let (path, kind) = stamp.key();
            if shared.is_some() {
                stamps.mark_silent(&root, root.join(path), kind);
            }
            silent(&label(stamp))
        }
        Ended::Unavailable(error) => {
            format!("the recorded artifacts could not be rechecked ({error})")
        }
    });
    why.map_err(|why| Refusal {
        why,
        differs: differs.load(Ordering::Relaxed),
    })
}

/// A marker that still counts, or one that could not be read, keeps the target out of reuse.
pub(super) fn disabled(marker: &Path) -> bool {
    !matches!(regular::open(marker), Ok(None)) && super::take_back::remembered(marker)
}

#[cfg(test)]
mod tests;
