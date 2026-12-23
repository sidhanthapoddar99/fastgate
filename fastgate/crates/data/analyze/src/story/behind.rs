//! Behind which runs a run waited in line: those that had their threads while it waited. The records
//! say when each run got its threads and when it ended, so no run has to note who was before it.

use crate::numbers::{millis, past_wait};
use crate::summary::RunRow;
use fastgate_analytics::commands::Command;
use serde::Serialize;
use std::cmp::Reverse;

/// A shorter wait, or a shorter time beside it, is no answer: a run gets its threads some
/// milliseconds after its wait, and nobody recorded how many.
const LEAST_MS: i64 = 1_000;
/// How many runs are named.
const MOST: usize = 3;
/// A run that started longer before the wait is not looked for.
const LONGEST_MS: i64 = 24 * 60 * 60 * 1_000;

/// The runs that had threads while this one waited, the most threads for the longest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Behind {
    pub runs: Vec<Holder>,
    /// How many there were, named or not.
    pub in_all: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Holder {
    pub run: RunRow,
    /// What it was granted. It can have taken or given back some on the way.
    pub threads: u32,
    pub memory_bytes: Option<u64>,
    /// How long of the wait it had them.
    pub together_ms: u64,
}

/// When the runs started that can have held up `run`, from the first of these milliseconds on and
/// before the second. `None` when it did not wait, or nobody knows.
pub fn held_up_in(run: &Command) -> Option<(i64, i64)> {
    let (from, to) = waiting(run)?;
    (to - from >= LEAST_MS).then_some((from.saturating_sub(LONGEST_MS), to))
}

/// Of `beside`, those that had threads while `run` waited, which `run` itself never had. `None` when
/// it did not wait, or nobody knows.
pub(super) fn behind(run: &Command, beside: &[Command]) -> Option<Behind> {
    held_up_in(run)?;
    let (from, to) = waiting(run)?;
    let holder = |other: &Command| {
        let threads = other.grant_threads?;
        let (_, got) = waiting(other)?;
        let together = to.min(ended(other)) - from.max(got);
        (together >= LEAST_MS && threads > 0).then(|| Holder {
            run: RunRow::of(other),
            threads,
            memory_bytes: other.grant_bytes,
            together_ms: together.unsigned_abs(),
        })
    };
    let mut runs: Vec<Holder> = beside.iter().filter_map(holder).collect();
    runs.sort_by_key(|holder| Reverse(u64::from(holder.threads) * holder.together_ms));
    let in_all = runs.len();
    runs.truncate(MOST);
    Some(Behind { runs, in_all })
}

/// From when to when it was in line, to some milliseconds.
fn waiting(run: &Command) -> Option<(i64, i64)> {
    let waited = run.whole.saturating_sub(past_wait(run)?);
    Some((run.started_ms, after(run, millis(waited))))
}

fn ended(run: &Command) -> i64 {
    after(run, millis(run.whole))
}

fn after(run: &Command, ms: u64) -> i64 {
    let ms = i64::try_from(ms).unwrap_or(i64::MAX);
    run.started_ms.saturating_add(ms)
}
