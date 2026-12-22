//! Decide reuse and check the target's disable marker under the same cache lock.

use super::{Attempt, Receipt, Results, checkout_id};
use crate::declared::Stamps;
use crate::input::{InputStamp, label, verify_input, verify_shared};
use crate::maintenance::{LockMode, with_ordinary};
use crate::probe::{self, Ended};
use fastgate_base::bounded_io::read_limit;
use fastgate_base::fs::regular;
use std::{
    path::Path,
    sync::Arc,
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

impl<T> Lookup<T> {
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
}

impl<T> BoundLookup<T> {
    pub fn into_attempt(self) -> Result<(Attempt, Lookup<T>), String> {
        match (self.attempt, self.decision) {
            (Some(attempt), decision) => Ok((attempt, decision)),
            (None, Lookup::Miss(why)) => Err(why),
            _ => Err("a sampled verdict disagreed, so the target's cache is disabled".into()),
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
        candidate: Result<Receipt, String>,
        decide: impl FnOnce(Receipt) -> Lookup<T>,
    ) -> BoundLookup<T> {
        let marker = self.disabled(target);
        let state = with_ordinary(&marker, LockMode::TryShared, |locked_marker| {
            if disabled(locked_marker) {
                return BoundLookup {
                    decision: Lookup::Disabled,
                    attempt: None,
                };
            }
            let decision = match candidate {
                Ok(receipt) => decide(receipt),
                Err(why) => Lookup::Miss(why),
            };
            let attempt = Attempt {
                target: target.into(),
                marker: marker.clone(),
            };
            BoundLookup {
                decision,
                attempt: Some(attempt),
            }
        });
        match state {
            Ok(bound) => bound,
            Err(_) => BoundLookup {
                decision: Lookup::Miss("the target's cache state could not be locked".into()),
                attempt: None,
            },
        }
    }
}

pub(super) fn verified_receipt(
    receipt: Option<Receipt>,
    root: &Path,
    stamps: &Stamps,
) -> Result<Receipt, String> {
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
) -> Result<(), String> {
    verify_within(root, stamps, artifacts, read_limit(None))
}

/// As [`verify_artifacts`], with the time each file has to answer.
fn verify_within(
    root: &Path,
    stamps: &Stamps,
    artifacts: Vec<InputStamp>,
    limit: Duration,
) -> Result<(), String> {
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
        .collect::<Result<_, _>>()?;
    let own = own.into_iter().map(|stamp| (stamp, None));
    let compiled = compiled
        .into_iter()
        .map(|(stamp, cell)| (stamp, Some(cell)));
    let inputs = Arc::new(own.chain(compiled).collect::<Vec<_>>());
    let place = root.clone();
    probe::each(&inputs, limit, move |(stamp, cell), until| match cell {
        None => verify_input(&place, stamp, until, SystemTime::now()),
        Some(cell) => verify_shared(&place, stamp, cell, until),
    })
    .map_err(|ended| match ended {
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
    })
}

/// A marker that still counts, or one that could not be read, keeps the target out of reuse.
pub(super) fn disabled(marker: &Path) -> bool {
    !matches!(regular::open(marker), Ok(None)) && super::doubt::remembered(marker)
}

#[cfg(test)]
mod tests;
