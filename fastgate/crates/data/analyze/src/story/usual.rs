//! How a run compares with the last green runs of the same command.

use super::same_command;
use crate::numbers::{middle, millis, past_wait};
use fastgate_analytics::commands::Command;
use fastgate_analytics::outcome;
use serde::Serialize;
use std::time::Duration;

/// So many of the last runs say what is usual, so a change of a week ago has gone out of it.
pub(crate) const LAST: usize = 20;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usual {
    /// How many earlier green runs it comes from.
    pub runs: usize,
    /// The middle of their times, each without its wait in line, which says how busy the machine
    /// was and nothing of the run.
    pub time_ms: u64,
    /// The same of this run. `None`: not known.
    pub this_ms: Option<u64>,
    /// Each target that ran here and in enough of them, the one that makes the most of the
    /// difference first.
    pub targets: Vec<Difference>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Difference {
    pub target: String,
    pub usual_ms: u64,
    pub this_ms: u64,
}

impl Difference {
    fn size(&self) -> u64 {
        self.usual_ms.abs_diff(self.this_ms)
    }
}

/// `None` below [`crate::ENOUGH`] such runs.
pub(super) fn of(run: &Command, earlier: &[&Command]) -> Option<Usual> {
    let like: Vec<&Command> = (earlier.iter().rev().copied())
        .filter(|other| same_command(run, other) && other.result() == outcome::PASSED)
        .filter(|other| past_wait(other).is_some())
        .take(LAST)
        .collect();
    let time = middle(like.iter().filter_map(|other| past_wait(other)).collect())?;
    let mut targets: Vec<Difference> = (run.targets.iter())
        .filter_map(|target| {
            let times = like
                .iter()
                .filter_map(|other| time_of(other, &target.target));
            Some(Difference {
                target: target.target.clone(),
                usual_ms: millis(middle(times.collect())?),
                this_ms: millis(target.wall),
            })
        })
        .collect();
    targets.sort_by_key(|target| std::cmp::Reverse(target.size()));
    Some(Usual {
        runs: like.len(),
        time_ms: millis(time),
        this_ms: past_wait(run).map(millis),
        targets,
    })
}

fn time_of(run: &Command, target: &str) -> Option<Duration> {
    let found = run.targets.iter().find(|t| t.target == target)?;
    Some(found.wall)
}
