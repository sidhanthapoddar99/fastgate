//! Decide reuse and bind its reset generation under the same cache lock.

use super::{Attempt, Receipt, Results, SampleRate, checkout_id};
use crate::maintenance::{reset_generation, with_ordinary};
use fast_gate_home::regular;
use fast_gate_observe::{
    ordinary::{InputStamp, refresh_inputs_at},
    probe,
};
use rustix::fs::FlockOperation;
use std::{
    path::Path,
    time::{Duration, Instant},
};

pub enum Lookup {
    Miss(&'static str),
    Hit(String),
    Sample(String),
    Disabled,
}

/// The reuse decision and the generation observed while judging it.
pub struct BoundLookup {
    decision: Lookup,
    attempt: Option<Attempt>,
}

impl BoundLookup {
    pub fn decision(self) -> Lookup {
        self.decision
    }

    pub fn into_attempt(self) -> Result<(Attempt, Lookup), &'static str> {
        match (self.attempt, self.decision) {
            (Some(attempt), decision) => Ok((attempt, decision)),
            (None, Lookup::Miss(why)) => Err(why),
            _ => Err("a sampled verdict disagreed, so the target's cache is disabled"),
        }
    }
}

impl Results {
    pub fn lookup(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
    ) -> BoundLookup {
        let until = Instant::now() + Duration::from_millis(650);
        self.lookup_verified(root, target, selector, sample, |saved| {
            let mut inputs = self.with_memo(root, selector, saved);
            let checkout = root.to_owned();
            let now = self.now();
            let check = probe::within(until, move || {
                refresh_inputs_at(&checkout, &mut inputs, until, now)
                    .map(|changed| (changed, inputs))
            });
            if let Ok(Some((changed, inputs))) = check {
                if changed {
                    self.keep_memo(root, selector, &inputs);
                }
                true
            } else {
                false
            }
        })
    }

    pub fn lookup_declared(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        current: &[InputStamp],
    ) -> BoundLookup {
        self.lookup_verified(root, target, selector, sample.for_declared(), |saved| {
            if saved != current {
                return false;
            }
            let prior = self.with_memo(root, selector, saved);
            if prior
                .iter()
                .zip(current)
                .any(|(left, right)| !left.same_revision(right))
            {
                self.keep_memo(root, selector, current);
            }
            true
        })
    }

    pub(super) fn lookup_verified(
        &self,
        root: &Path,
        target: &str,
        selector: &str,
        sample: SampleRate,
        verify: impl FnOnce(Vec<InputStamp>) -> bool,
    ) -> BoundLookup {
        let marker = self.disabled(target);
        let candidate = if matches!(regular::open(&marker), Ok(None)) {
            verified_receipt(self.receipt(selector), root, verify)
        } else {
            Err("no previous pass for this command, tools and environment")
        };
        let state = with_ordinary(
            &marker,
            FlockOperation::NonBlockingLockShared,
            |locked_marker| {
                let reset = enabled_generation(locked_marker)?;
                let decision = match candidate {
                    Ok((_, saved)) if reset != saved => {
                        Lookup::Miss("the previous pass predates re-enabling this target")
                    }
                    Ok((id, _)) if sample.choose() => Lookup::Sample(id),
                    Ok((id, _)) => Lookup::Hit(id),
                    Err(why) => Lookup::Miss(why),
                };
                let attempt = Attempt {
                    target: target.into(),
                    marker: marker.clone(),
                    reset,
                };
                Ok(BoundLookup {
                    decision,
                    attempt: Some(attempt),
                })
            },
        );
        match state {
            Ok(Ok(bound)) => bound,
            Ok(Err(decision)) => BoundLookup {
                decision,
                attempt: None,
            },
            Err(_) => BoundLookup {
                decision: Lookup::Miss("the target's cache state could not be locked"),
                attempt: None,
            },
        }
    }
}

fn verified_receipt(
    receipt: Option<Receipt>,
    root: &Path,
    verify: impl FnOnce(Vec<InputStamp>) -> bool,
) -> Result<(String, Option<Vec<u8>>), &'static str> {
    let receipt = receipt.ok_or("no previous pass for this command, tools and environment")?;
    if receipt.artifact_checkout.as_ref().is_some_and(|producer| {
        root.canonicalize()
            .ok()
            .is_none_or(|root| checkout_id(&root) != *producer)
    }) || !artifact_inputs_match(root, receipt.artifacts)
        || !verify(receipt.inputs)
    {
        return Err("a recorded input changed or could not be rechecked");
    }
    Ok((receipt.run_id, receipt.reset))
}

fn artifact_inputs_match(root: &Path, artifacts: Vec<InputStamp>) -> bool {
    if artifacts.is_empty() {
        return true;
    }
    let root = root.to_owned();
    let until = Instant::now() + Duration::from_secs(2);
    probe::within(until, move || {
        fast_gate_observe::ordinary::inputs_match(&root, &artifacts, until)
    })
    .unwrap_or(false)
}

pub(super) fn enabled_generation(marker: &Path) -> Result<Option<Vec<u8>>, Lookup> {
    if !matches!(regular::open(marker), Ok(None)) {
        return Err(Lookup::Disabled);
    }
    reset_generation(marker)
        .map_err(|_| Lookup::Miss("the target's reset record could not be read"))
}
