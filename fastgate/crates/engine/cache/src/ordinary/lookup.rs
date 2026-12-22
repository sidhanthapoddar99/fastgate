//! Decide reuse and check the target's disable marker under the same cache lock.

use super::{Attempt, Receipt, Results, checkout_id};
use crate::declared::Stamps;
use crate::input::{InputStamp, verify_inputs_at, verify_shared};
use crate::maintenance::{LockMode, with_ordinary};
use crate::probe;
use fastgate_base::fs::regular;
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime},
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
    if artifacts.is_empty() {
        return Ok(());
    }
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
            (stamp, cell)
        })
        .collect();
    let until = Instant::now() + Duration::from_secs(2);
    probe::within(until, move || {
        if !own.is_empty() {
            verify_inputs_at(&root, &own, until, SystemTime::now())?;
        }
        compiled
            .iter()
            .try_for_each(|(stamp, cell)| verify_shared(&root, stamp, cell, until))
    })
    .map_err(|error| format!("the recorded artifacts could not be rechecked ({error})"))?
}

/// A marker that still counts, or one that could not be read, keeps the target out of reuse.
pub(super) fn disabled(marker: &Path) -> bool {
    !matches!(regular::open(marker), Ok(None)) && super::doubt::remembered(marker)
}
