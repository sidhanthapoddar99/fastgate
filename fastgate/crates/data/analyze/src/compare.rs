//! Whether some runs were faster than others: two sets of runs, such as two weeks or two versions,
//! or two single runs. Only like is held against like, and what has no partner is counted and
//! named. The core time and the threads used stand apart, because less core time is less work and
//! more threads used is better scheduling.

mod judge;
mod like;
mod two;
mod update;

pub use judge::{Change, FEW, Side, Verdict};
pub use like::{Changes, Group, RunKey, Sides, TargetKey};
pub(crate) use like::{Number, Sample, is_whole_and_green};
pub use two::{
    Did, Judged, Numbers, One, OnlyIn, StagePair, TargetPair, TwoRuns, Unlike, two_runs,
};
pub use update::{OfFastgate, SlowerUpdate, slower_since_update};

use fastgate_analytics::commands::Command;
use fastgate_analytics::outcome;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    /// Whole commands: the same words, the same targets, the same passes reused.
    pub commands: Table<RunKey>,
    /// Targets that ran whole, whatever ran beside them.
    pub targets: Table<TargetKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Table<K> {
    pub before: Taken,
    pub after: Taken,
    pub time: Counts,
    pub core: Counts,
    pub threads_used: Counts,
    /// What the clear changes come to over the runs after, below zero for less.
    pub clear_time_ms: f64,
    pub clear_core_ms: f64,
    /// The largest clear change first, and those with too few runs last.
    pub pairs: Vec<Pair<K>>,
    /// How many pairs there are, listed or not.
    pub pairs_in_all: usize,
    /// What one side alone has, the most runs first.
    pub alone: Vec<Alone<K>>,
    pub alone_in_all: usize,
}

impl<K> Table<K> {
    /// The three numbers of a run by name, how many pairs differ in each, and the words for the
    /// two ways to differ: less time is faster.
    pub fn numbers(&self) -> [(&'static str, &Counts, [&'static str; 2]); 3] {
        [
            ("time", &self.time, ["faster", "slower"]),
            ("core time", &self.core, ["less", "more"]),
            ("threads used", &self.threads_used, ["less", "more"]),
        ]
    }
}

/// What became of the runs of one side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Taken {
    /// All of them: runs in the table of commands, and in the table of targets the times that a
    /// target ran.
    pub runs: usize,
    pub compared: usize,
    /// They have no partner on the other side.
    pub alone: usize,
    /// They were not green, so they can have stopped early.
    pub not_green: usize,
    /// They ran some of the target's cases.
    pub narrowed: usize,
    /// Nobody knows which command they were.
    pub unknown_words: usize,
}

/// How many pairs had which verdict.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub less: usize,
    pub more: usize,
    pub no_clear_difference: usize,
    pub too_few_runs: usize,
    /// How many of the clear ones can be a wait for others.
    pub can_be_waiting: usize,
}

impl Counts {
    fn add(&mut self, change: &Change) {
        self.can_be_waiting += usize::from(change.can_be_waiting);
        *match change.verdict {
            Verdict::Less => &mut self.less,
            Verdict::More => &mut self.more,
            Verdict::NoClearDifference => &mut self.no_clear_difference,
            Verdict::TooFewRuns => &mut self.too_few_runs,
        } += 1;
    }
}

/// Runs that are alike, on both sides.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pair<K> {
    pub what: K,
    pub before: Group,
    pub after: Group,
    #[serde(flatten)]
    pub changes: Changes,
}

/// Runs that only one side has.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alone<K> {
    pub what: K,
    /// One of the two is zero.
    pub before: usize,
    pub after: usize,
}

/// The runs `before` against the runs `after`, with at most `top` rows in a list, of one target
/// when `only` names it.
pub fn compare(
    before: &[&Command],
    after: &[&Command],
    only: Option<&str>,
    top: usize,
) -> Comparison {
    let sides = [before, after];
    Comparison {
        commands: table(sides.map(by_command), top),
        targets: table(sides.map(|runs| by_target(runs, only)), top),
    }
}

/// The samples of one side by what they are alike in, and what was left out.
struct Found<K> {
    groups: BTreeMap<K, Vec<Sample>>,
    taken: Taken,
}

impl<K: Ord> Found<K> {
    fn new() -> Self {
        Self {
            groups: BTreeMap::new(),
            taken: Taken::default(),
        }
    }

    fn add(&mut self, key: K, sample: Sample) {
        self.groups.entry(key).or_default().push(sample);
    }
}

fn by_command(runs: &[&Command]) -> Found<RunKey> {
    let mut found = Found::new();
    for run in runs {
        found.taken.runs += 1;
        match RunKey::of(run) {
            _ if run.result() != outcome::PASSED => found.taken.not_green += 1,
            None => found.taken.unknown_words += 1,
            Some(key) => found.add(key, Sample::run(run)),
        }
    }
    found
}

fn by_target(runs: &[&Command], only: Option<&str>) -> Found<TargetKey> {
    let mut found = Found::new();
    for run in runs {
        let ran = (run.targets.iter())
            .filter(|t| !t.wall.is_zero() && only.is_none_or(|only| only == t.target));
        for target in ran {
            found.taken.runs += 1;
            if is_whole_and_green(run, target) {
                found.add(TargetKey::of(run, target), Sample::target(target));
            } else if target.status == outcome::PASSED {
                found.taken.narrowed += 1;
            } else {
                found.taken.not_green += 1;
            }
        }
    }
    found
}

fn table<K: Ord>([mut before, mut after]: [Found<K>; 2], top: usize) -> Table<K> {
    let mut pairs = Vec::new();
    let mut alone = Vec::new();
    for (key, was) in std::mem::take(&mut before.groups) {
        match after.groups.remove(&key) {
            Some(is) => {
                before.taken.compared += was.len();
                after.taken.compared += is.len();
                pairs.push(pair(key, &was, &is));
            }
            None => {
                before.taken.alone += was.len();
                alone.push(only_one(key, was.len(), 0));
            }
        }
    }
    for (key, is) in after.groups {
        after.taken.alone += is.len();
        alone.push(only_one(key, 0, is.len()));
    }
    alone.sort_by_key(|alone| Reverse(alone.before + alone.after));
    let counts = |number: fn(&Changes) -> &Change| {
        let mut counts = Counts::default();
        (pairs.iter()).for_each(|pair| counts.add(number(&pair.changes)));
        counts
    };
    let clear = |number: fn(&Changes) -> &Change| -> f64 {
        let all = pairs.iter().map(|p| number(&p.changes).over_the_runs());
        // The sum of nothing is -0.0, which a page would show.
        all.sum::<f64>() + 0.0
    };
    let (time, core) = (counts(|c| &c.time_ms), counts(|c| &c.core_ms));
    let threads_used = counts(|c| &c.threads_used);
    let (clear_time_ms, clear_core_ms) = (clear(|c| &c.time_ms), clear(|c| &c.core_ms));
    pairs.sort_by(largest_first);
    let (pairs_in_all, alone_in_all) = (pairs.len(), alone.len());
    pairs.truncate(top);
    alone.truncate(top);
    Table {
        before: before.taken,
        after: after.taken,
        time,
        core,
        threads_used,
        clear_time_ms,
        clear_core_ms,
        pairs,
        pairs_in_all,
        alone,
        alone_in_all,
    }
}

fn pair<K>(what: K, before: &[Sample], after: &[Sample]) -> Pair<K> {
    Pair {
        what,
        before: Group::of(before),
        after: Group::of(after),
        changes: Changes::between(before, after),
    }
}

fn only_one<K>(what: K, before: usize, after: usize) -> Alone<K> {
    Alone {
        what,
        before,
        after,
    }
}

/// By what the clear changes of a pair come to, then by how many runs it has.
fn largest_first<K>(a: &Pair<K>, b: &Pair<K>) -> std::cmp::Ordering {
    let size = |pair: &Pair<K>| {
        let changes = &pair.changes;
        let times = [&changes.time_ms, &changes.core_ms].map(|c| c.over_the_runs().abs());
        times[0].max(times[1])
    };
    let rest = |pair: &Pair<K>| {
        let clear = pair.changes.all().iter().any(|c| c.verdict.is_clear());
        let few = pair.before.runs.min(pair.after.runs) < FEW;
        (
            Reverse(clear),
            few,
            Reverse(pair.before.runs + pair.after.runs),
        )
    };
    size(b)
        .total_cmp(&size(a))
        .then_with(|| rest(a).cmp(&rest(b)))
}
