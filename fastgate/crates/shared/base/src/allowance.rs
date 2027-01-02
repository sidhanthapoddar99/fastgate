//! What a run may use of the computer and what it does use, in one set of words for the queue, its
//! JSON and the live view: maximum, allowed now, busy, used and held back by.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The threads of one run, or of all runs together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadUse {
    /// A run’s maximum, or the current machine budget for all runs together.
    pub maximum: u32,
    /// A run’s current limit. The sum across runs can exceed the budget when they share CPUs.
    pub allowed_now: u32,
    /// The threads that work at this moment. `None` when nobody could measure them.
    pub busy: Option<f64>,
    /// Busy over allowed since the run started, as a part of 1. It goes above 1 when the run's
    /// programs start more threads than it was allowed. `None` when a part of it is not known.
    pub used: Option<f64>,
    /// Why it has no more now. Left out when the reason is not known. At its maximum only a run
    /// that asked for less than the computer allows has one: its own tests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back_by: Option<HeldBack>,
}

impl ThreadUse {
    /// Why it has no more now, as a person is told it. One that has its maximum got all it asked
    /// for, so nothing holds it back.
    pub fn held_back(&self) -> Option<HeldBack> {
        self.held_back_by
            .filter(|_| self.allowed_now < self.maximum)
    }
}

/// The most recent release to contenders. A later grant is a separate
/// decision, so these names never imply that the entire offer was taken.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSharing {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows_jobs: Option<bool>,
    pub returned: u32,
    pub for_runs: Vec<String>,
}

impl ThreadSharing {
    pub fn is_empty(&self) -> bool {
        self.follows_jobs.is_none() && self.returned == 0
    }
    pub fn words(&self) -> Option<String> {
        if self.returned > 0 {
            let unit = if self.returned == 1 {
                "thread"
            } else {
                "threads"
            };
            return Some(format!(
                "Gave back {} {unit} for {}",
                self.returned,
                self.for_runs.join(", ")
            ));
        }
        self.follows_jobs.map(|live| {
            if live {
                "Compiler jobs follow the queue"
            } else {
                "This command keeps its starting width"
            }
            .to_owned()
        })
    }
}

/// The memory of one run, or of all runs together, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryUse {
    /// The most it may ever get.
    pub maximum: u64,
    /// What it may use at this moment.
    pub allowed_now: u64,
    /// What it uses at this moment. `None` when nobody could measure it.
    pub in_use: Option<u64>,
}

/// What keeps a run from more threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HeldBack {
    /// There is no memory for one more thread.
    Memory,
    /// Other runs have the rest.
    OtherRuns,
    /// Its own tests have no use for more.
    OwnTests,
}

impl HeldBack {
    /// What stands after "held back by".
    pub const fn words(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::OtherRuns => "other runs",
            Self::OwnTests => "its own tests",
        }
    }
}

/// What a run has used of the threads it was allowed, from its start on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spent {
    /// The processor time of all its programs.
    pub cpu: Duration,
    /// The threads that it was allowed times how long it was allowed them.
    pub allowed: Duration,
}

impl Spent {
    /// Busy over allowed, as a part of 1 to two decimals. `None` before any time has passed.
    pub fn used(self) -> Option<f64> {
        let allowed = self.allowed.as_secs_f64();
        (allowed > 0.0).then(|| hundredths(self.cpu.as_secs_f64() / allowed))
    }

    /// Both added up, so that a long run with many threads counts for more than a short one.
    pub fn and(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.saturating_add(other.cpu),
            allowed: self.allowed.saturating_add(other.allowed),
        }
    }
}

/// `n` to two decimals, as the words above are written.
pub fn hundredths(n: f64) -> f64 {
    (n * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_is_busy_over_allowed_and_a_long_run_counts_for_more() {
        let spent = |cpu, allowed| Spent {
            cpu: Duration::from_secs(cpu),
            allowed: Duration::from_secs(allowed),
        };
        assert_eq!(spent(60, 84).used(), Some(0.71));
        assert_eq!(spent(3, 2).used(), Some(1.5));
        assert_eq!(spent(0, 0).used(), None, "no time has passed");
        let both = spent(90, 100).and(spent(0, 800));
        assert_eq!(both.used(), Some(0.1));
    }

    /// Its own tests had no use for more than it got, which its maximum says.
    #[test]
    fn a_run_with_all_it_asked_for_is_not_held_back() {
        let of = |allowed_now| ThreadUse {
            maximum: 16,
            allowed_now,
            held_back_by: Some(HeldBack::OwnTests),
            ..ThreadUse::default()
        };
        assert_eq!(of(8).held_back(), Some(HeldBack::OwnTests));
        assert_eq!(of(16).held_back(), None);
    }

    #[test]
    fn a_reason_that_nobody_knows_is_left_out_and_a_number_is_null() {
        let mut threads = ThreadUse {
            maximum: 28,
            allowed_now: 16,
            busy: Some(11.4),
            used: Some(0.71),
            held_back_by: Some(HeldBack::OtherRuns),
        };
        let told = serde_json::to_value(threads).expect("it serializes");
        let expected = serde_json::json!({
            "maximum": 28, "allowed_now": 16, "busy": 11.4, "used": 0.71,
            "held_back_by": "other-runs",
        });
        assert_eq!(told, expected);
        (threads.busy, threads.used, threads.held_back_by) = (None, None, None);
        let told = serde_json::to_value(threads).expect("it serializes");
        let expected = serde_json::json!({
            "maximum": 28, "allowed_now": 16, "busy": null, "used": null,
        });
        assert_eq!(told, expected);
        let read: ThreadUse = serde_json::from_value(told).expect("it reads");
        assert_eq!(read, threads);
    }
}
