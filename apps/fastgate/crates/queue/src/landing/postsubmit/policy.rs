//! Assignment of the postsubmit lane and accounting across attempts.

use super::Receipt;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const PREEMPTIONS_BEFORE_PROTECTION: u32 = 2;
const MAX_UNVERIFIED_AGE: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deferral {
    pub since_ms: u64,
    pub next_probe_ms: u64,
    #[serde(default)]
    pub(super) spent_window: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Completion {
    Finished,
    Refused,
    Preempted,
    Deferred(Deferral),
}

impl Completion {
    pub(super) fn spends_window(self) -> bool {
        !matches!(
            self,
            Self::Refused
                | Self::Deferred(Deferral {
                    spent_window: false,
                    ..
                })
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Lane {
    Speculative,
    Protected,
}

/// The lane is fixed at claim time. Only a recorded completion changes its counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::landing) struct AttemptPolicy {
    lane: Lane,
    unverified_since_ms: u64,
    confirmed_preemptions: u32,
    protected_attempt_spent: bool,
}

impl AttemptPolicy {
    pub(super) fn claim<'a>(
        first: &Receipt,
        members: impl Iterator<Item = &'a Receipt>,
        now_ms: u64,
    ) -> Self {
        let prior = first.batch.as_ref().and_then(|report| report.policy);
        let unverified_since_ms = members
            .filter_map(|receipt| receipt.landed_at_ms)
            .chain(prior.map(|report| report.unverified_since_ms))
            .min()
            .unwrap_or(now_ms);
        let confirmed_preemptions = prior.map_or(0, |report| report.confirmed_preemptions);
        let protected_attempt_spent = prior.is_some_and(|report| report.protected_attempt_spent);
        let waited = Duration::from_millis(now_ms.saturating_sub(unverified_since_ms));
        let lane = if !protected_attempt_spent
            && (confirmed_preemptions >= PREEMPTIONS_BEFORE_PROTECTION
                || waited >= MAX_UNVERIFIED_AGE)
        {
            Lane::Protected
        } else {
            Lane::Speculative
        };
        Self {
            lane,
            unverified_since_ms,
            confirmed_preemptions,
            protected_attempt_spent,
        }
    }

    pub(super) fn is_protected(self) -> bool {
        self.lane == Lane::Protected
    }

    pub(super) fn record(mut self, completion: Completion) -> Self {
        if matches!(completion, Completion::Preempted) {
            self.confirmed_preemptions = self.confirmed_preemptions.saturating_add(1);
        }
        self.protected_attempt_spent |= self.is_protected() && completion.spends_window();
        self
    }
}
