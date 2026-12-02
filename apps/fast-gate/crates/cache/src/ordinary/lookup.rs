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

pub enum Lookup<T = String> {
    Miss(&'static str),
    Hit(T),
    Sample(T),
    Disabled,
}

/// The reuse decision and the generation observed while judging it.
pub struct BoundLookup<T = String> {
    decision: Lookup<T>,
    attempt: Option<Attempt>,
}

impl<T> BoundLookup<T> {
    pub fn decision(self) -> Lookup<T> {
        self.decision
    }

    pub fn into_attempt(self) -> Result<(Attempt, Lookup<T>), &'static str> {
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
            self.refresh_memo(root, selector, &prior, current);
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
        let candidate = if matches!(regular::open(&self.disabled(target)), Ok(None)) {
            verified_receipt(self.receipt(selector), root, verify)
        } else {
            Err("no previous pass for this command, tools and environment")
        };
        self.bind_lookup(target, candidate, |receipt| {
            if sample.choose() {
                Lookup::Sample(receipt.run_id)
            } else {
                Lookup::Hit(receipt.run_id)
            }
        })
    }

    pub(super) fn bind_lookup<T>(
        &self,
        target: &str,
        candidate: Result<Receipt, &'static str>,
        decide: impl FnOnce(Receipt) -> Lookup<T>,
    ) -> BoundLookup<T> {
        let marker = self.disabled(target);
        let state = with_ordinary(
            &marker,
            FlockOperation::NonBlockingLockShared,
            |locked_marker| -> Result<_, Refusal> {
                let reset = enabled_generation(locked_marker)?;
                let decision = match candidate {
                    Ok(receipt) if reset != receipt.reset => {
                        Lookup::Miss("the previous pass predates re-enabling this target")
                    }
                    Ok(receipt) => decide(receipt),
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
            Ok(Err(why)) => BoundLookup {
                decision: why.lookup(),
                attempt: None,
            },
            Err(_) => BoundLookup {
                decision: Lookup::Miss("the target's cache state could not be locked"),
                attempt: None,
            },
        }
    }
}

pub(super) fn verified_receipt(
    receipt: Option<Receipt>,
    root: &Path,
    verify: impl FnOnce(Vec<InputStamp>) -> bool,
) -> Result<Receipt, &'static str> {
    let mut receipt = receipt.ok_or("no previous pass for this command, tools and environment")?;
    if receipt.artifact_checkout.as_ref().is_some_and(|producer| {
        root.canonicalize()
            .ok()
            .is_none_or(|root| checkout_id(&root) != *producer)
    }) || !artifact_inputs_match(root, std::mem::take(&mut receipt.artifacts))
        || !verify(std::mem::take(&mut receipt.inputs))
    {
        return Err("a recorded input changed or could not be rechecked");
    }
    Ok(receipt)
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

pub(super) enum Refusal {
    Miss(&'static str),
    Disabled,
}

impl Refusal {
    fn lookup<T>(self) -> Lookup<T> {
        match self {
            Self::Miss(why) => Lookup::Miss(why),
            Self::Disabled => Lookup::Disabled,
        }
    }
}

pub(super) fn enabled_generation(marker: &Path) -> Result<Option<Vec<u8>>, Refusal> {
    if !matches!(regular::open(marker), Ok(None)) {
        return Err(Refusal::Disabled);
    }
    reset_generation(marker)
        .map_err(|_| Refusal::Miss("the target's reset record could not be read"))
}
