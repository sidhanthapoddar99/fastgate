//! Whether the machine held the runs back: what they waited for in line, how many were at work at
//! once, and how much of the memory they were granted their targets held.

use crate::compare::Side;
use crate::numbers::{Cost, Stage, past_wait, share, stages};
use crate::story::from_first_to_last;
use crate::summary::{RunRow, Wait, in_line, waits};
use fastgate_analytics::commands::Command;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Machine {
    pub cost: Cost,
    pub stages: Vec<Stage>,
    /// What the runs waited for, the longest first.
    pub waits: Vec<Wait>,
    /// The runs that waited the longest, first.
    pub longest: Vec<Waited>,
    pub beside: Beside,
    pub memory: Memory,
}

/// A run that waited in line.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Waited {
    pub run: RunRow,
    /// The queue's word for what held it the longest, and the queue's sentence.
    pub kind: Option<String>,
    pub reason: Option<String>,
}

/// How many of the runs were at work at once, from the first one's first target to the last one's
/// last. A run is at work from the start of its first target to the end of its last one.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Beside {
    /// By how many, from none on. The last row, of [`MANY`], holds the time of more too.
    pub at_once: Vec<AtOnce>,
    /// How many runs with targets are in it, and how many are not, because they do not say when
    /// their targets ran or how many threads they had.
    pub runs: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AtOnce {
    pub runs: usize,
    pub ms: u64,
    /// Of the time from the first to the last.
    pub share: Option<f64>,
    /// The threads that these runs were granted together, on average.
    pub threads: Option<f64>,
}

/// From so many runs at once on, one row holds them all.
pub const MANY: usize = 6;

/// The memory that the runs were granted, against what their targets held.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Memory {
    /// By the targets that ran, the most memory granted over time first.
    pub rows: Vec<MemoryOf>,
    pub in_all: usize,
    /// How many runs with targets say both, and how many do not.
    pub runs: usize,
    pub unknown: usize,
}

/// The runs in which the same targets ran.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemoryOf {
    pub project: String,
    pub targets: Vec<String>,
    pub runs: usize,
    /// Of all the memory granted, for as long as the runs had it.
    pub share: Option<f64>,
    pub granted_bytes: Side,
    /// The most that each target held at once, added up over the targets of a run. They need not
    /// have held it at the same moment, so it is at least what they held together.
    pub held_bytes: Side,
    /// The second as a part of the first, run by run.
    pub held_share: Side,
}

/// The answer about these runs, with at most `top` rows in a list.
pub fn machine(runs: &[&Command], top: usize) -> Machine {
    let mut longest: Vec<&Command> = (runs.iter().copied())
        .filter(|run| !in_line(run).is_zero())
        .collect();
    longest.sort_by_key(|run| Reverse(in_line(run)));
    let waited = |run: &Command| Waited {
        run: RunRow::of(run),
        kind: run.wait_kind.clone(),
        reason: run.wait_reason.clone(),
    };
    Machine {
        cost: Cost::of(runs.iter().copied()),
        stages: stages(runs.iter().copied()),
        waits: waits(runs),
        longest: longest.into_iter().take(top).map(waited).collect(),
        beside: beside(runs),
        memory: memory(runs, top),
    }
}

fn ran_a_target(run: &Command) -> bool {
    run.targets.iter().any(|target| !target.wall.is_zero())
}

/// When the run was at work, in milliseconds of the clock, and its threads.
fn at_work(run: &Command) -> Option<(i64, i64, u32)> {
    let (start, end) = from_first_to_last(run)?;
    let at = |after: Duration| {
        let after = i64::try_from(after.as_millis()).ok()?;
        run.started_ms.checked_add(after)
    };
    Some((at(start)?, at(end)?, run.grant_threads?))
}

fn beside(runs: &[&Command]) -> Beside {
    let ran = runs.iter().filter(|run| ran_a_target(run));
    let known: Vec<Option<(i64, i64, u32)>> = ran.map(|run| at_work(run)).collect();
    let unknown = known.iter().filter(|run| run.is_none()).count();
    let mut turns: Vec<(i64, i64, i64)> = Vec::new();
    for (start, end, threads) in known.iter().flatten() {
        let threads = i64::from(*threads);
        turns.extend([(*start, 1, threads), (*end, -1, -threads)]);
    }
    turns.sort_unstable();
    // The time with so many runs at once, and that time times their threads.
    let mut found = [(0_i64, 0_i64); MANY + 1];
    let (mut at_once, mut threads) = (0_i64, 0_i64);
    let mut last = turns.first().map_or(0, |turn| turn.0);
    for (at, run, its_threads) in turns {
        let row = &mut found[usize::try_from(at_once).unwrap_or(0).min(MANY)];
        row.0 += at - last;
        row.1 = (row.1).saturating_add((at - last).saturating_mul(threads));
        (last, at_once, threads) = (at, at_once + run, threads + its_threads);
    }
    let ms = |ms: i64| u64::try_from(ms).unwrap_or(0);
    let all = Duration::from_millis(ms(found.iter().map(|row| row.0).sum()));
    let row = |(runs, (time, threads)): (usize, (i64, i64))| {
        let time = Duration::from_millis(ms(time));
        AtOnce {
            runs,
            ms: ms(found[runs].0),
            share: share(time, all),
            threads: share(Duration::from_millis(ms(threads)), time),
        }
    };
    Beside {
        at_once: (found.into_iter().enumerate())
            .filter(|(_, (time, _))| *time > 0)
            .map(row)
            .collect(),
        runs: known.len() - unknown,
        unknown,
    }
}

/// One run's memory: what it was granted, for how long, and what its targets held.
struct Held {
    granted: f64,
    seconds: f64,
    held: f64,
}

impl Held {
    fn of(run: &Command) -> Option<Self> {
        let started = run.targets.iter().filter(|t| !t.wall.is_zero());
        let held: u64 = started
            .map(|target| target.peak_bytes)
            .sum::<Option<u64>>()?;
        Some(Self {
            granted: bytes(run.grant_bytes.filter(|bytes| *bytes > 0)?),
            seconds: past_wait(run)?.as_secs_f64(),
            held: bytes(held),
        })
    }
}

/// No memory has more bytes than a float counts one by one.
#[allow(clippy::cast_precision_loss)]
fn bytes(bytes: u64) -> f64 {
    bytes as f64
}

fn memory(runs: &[&Command], top: usize) -> Memory {
    let mut unknown = 0;
    let mut found: BTreeMap<(&str, Vec<&str>), Vec<Held>> = BTreeMap::new();
    for run in runs.iter().filter(|run| ran_a_target(run)) {
        let Some(held) = Held::of(run) else {
            unknown += 1;
            continue;
        };
        let started = run.targets.iter().filter(|t| !t.wall.is_zero());
        let mut targets: Vec<&str> = started.map(|t| t.target.as_str()).collect();
        targets.sort_unstable();
        let key = (run.project.as_str(), targets);
        found.entry(key).or_default().push(held);
    }
    let over_time = |runs: &[Held]| -> f64 { runs.iter().map(|r| r.granted * r.seconds).sum() };
    let all: f64 = found.values().map(|runs| over_time(runs)).sum();
    let (in_all, known) = (found.len(), found.values().map(Vec::len).sum());
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by(|a, b| over_time(&b.1).total_cmp(&over_time(&a.1)));
    found.truncate(top);
    let row = |((project, targets), runs): ((&str, Vec<&str>), Vec<Held>)| {
        let side = |of: fn(&Held) -> f64| Side::of(runs.iter().map(|run| Some(of(run))));
        MemoryOf {
            project: project.to_owned(),
            targets: targets.into_iter().map(str::to_owned).collect(),
            runs: runs.len(),
            share: (all > 0.0).then(|| over_time(&runs) / all),
            granted_bytes: side(|run| run.granted),
            held_bytes: side(|run| run.held),
            held_share: side(|run| run.held / run.granted),
        }
    };
    Memory {
        rows: found.into_iter().map(row).collect(),
        in_all,
        runs: known,
        unknown,
    }
}
