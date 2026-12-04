use super::{Id, Job, Outcome, PostsubmitState, Receipt, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

pub(super) const KEEP_RECEIPTS: usize = 50;
pub(super) const LIVE_LIMIT: usize = 64;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ledger {
    pub last: u64,
    pub states: Vec<State>,
    #[serde(default)]
    pub pushable: BTreeMap<PathBuf, String>,
    /// The postsubmit claim or retirement time, whichever is later.
    #[serde(default)]
    postsubmit_watermark_ms: Option<u64>,
}

impl Ledger {
    pub fn check(&self) -> Result<(), &'static str> {
        let mut previous = 0;
        let mut running = false;
        for state in &self.states {
            let id = state.job().id.0;
            if id <= previous || id > self.last {
                return Err("landing IDs in the journal are not in order");
            }
            if matches!(state, State::Running(_) | State::Promoting(_, _))
                && std::mem::replace(&mut running, true)
            {
                return Err("more than one landing is running in the journal");
            }
            if let State::Finished(receipt) = state
                && matches!(receipt.postsubmit, PostsubmitState::Retry(_))
                && receipt.retry_id().is_none()
            {
                return Err("an interrupted postsubmit receipt lacks its batch identity");
            }
            previous = id;
        }
        Ok(())
    }

    pub fn postsubmit_wait(&self, now_ms: u64, window: Duration) -> Duration {
        self.postsubmit_watermark_ms.map_or(Duration::ZERO, |last| {
            window.saturating_sub(Duration::from_millis(now_ms.saturating_sub(last)))
        })
    }

    pub fn mark_postsubmit(&mut self, now_ms: u64) {
        self.postsubmit_watermark_ms = Some(self.postsubmit_watermark_ms.unwrap_or(0).max(now_ms));
    }

    pub fn position(&self, id: Id) -> Result<usize, &'static str> {
        self.states
            .binary_search_by_key(&id, |state| state.job().id)
            .map_err(|_| {
                if id.0 <= self.last {
                    "the landing receipt has expired"
                } else {
                    "the landing ID has never been issued"
                }
            })
    }

    pub fn ahead(&self) -> Vec<Job> {
        self.states
            .iter()
            .filter_map(|state| match state {
                State::Queued(job) | State::Running(job) | State::Promoting(job, _) => {
                    Some(job.clone())
                }
                State::Finished(_) => None,
            })
            .collect()
    }

    pub fn running(&self) -> Option<&Job> {
        self.states.iter().find_map(|state| match state {
            State::Running(job) | State::Promoting(job, _) => Some(job),
            _ => None,
        })
    }

    pub fn staged(&self, job: &Job) -> Option<&Outcome> {
        self.states.iter().find_map(|state| match state {
            State::Promoting(promotion, outcome) if promotion == job => Some(outcome),
            _ => None,
        })
    }

    pub fn live_count(&self) -> usize {
        self.states
            .iter()
            .filter(|state| retired(state).is_none())
            .count()
    }

    /// Trim only terminal results. A landed receipt with a pending postsubmit job stays reachable.
    pub fn trim(&mut self) -> Vec<(Job, u32)> {
        let retired_count = self.states.iter().filter_map(retired).count();
        let excess = retired_count.saturating_sub(KEEP_RECEIPTS);
        let mut removed = Vec::with_capacity(excess);
        self.states.retain(|state| {
            if let Some(receipt) = retired(state).filter(|_| removed.len() < excess) {
                let attempts = receipt.batch.as_ref().map_or(1, |batch| batch.attempt);
                removed.push((receipt.job.clone(), attempts));
                return false;
            }
            true
        });
        removed
    }
}

fn retired(state: &State) -> Option<&Receipt> {
    match state {
        State::Finished(receipt)
            if !receipt.postsubmit.outstanding() && receipt.retry_id().is_none() =>
        {
            Some(receipt)
        }
        _ => None,
    }
}
