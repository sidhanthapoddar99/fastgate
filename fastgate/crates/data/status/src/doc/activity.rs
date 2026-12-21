//! The kept commands added up per time bucket, starter and project, for a view that charts them.

use serde::{Deserialize, Serialize};

/// Sums of the kept commands per time bucket, starter and project. Read only while a view asks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub read_at_ms: u64,
    /// When the oldest kept command started: there are numbers from then on.
    pub oldest_ms: Option<i64>,
    /// The store keeps this many days that have commands.
    pub keep_days: u32,
    /// One per local hour, starter and project with commands, for today and the 6 days before,
    /// newest first. A command counts under the hour and day it ended in.
    pub hours: Vec<Bucket>,
    /// One per local day, starter and project with commands, for every kept day (today too),
    /// newest first.
    pub days: Vec<Bucket>,
    /// One per range (1, 7, 30 and 92 days back from today, today included), starter, and
    /// without or with narrowed runs.
    pub starters: Vec<StarterSums>,
    /// Buckets left out by the bound on rows, newest kept first. 0: nothing was left out.
    pub left_out: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bucket {
    /// Days before today, by the local calendar, and the day itself, `2026-12-12`.
    pub age: u32,
    pub day: String,
    /// The local hour, 0 to 23, in `hours`; `None` in `days`.
    pub hour: Option<u8>,
    /// The agent's name (`Claude Code`, `Codex`, ...), or `person`, `ci`, `script`, `unknown`.
    pub starter: String,
    pub project: String,
    /// Its commands were given `--filter` or `--case`. Every hour or day with both kinds has one
    /// bucket of each, so a view that leaves narrowed runs out takes only the others.
    #[serde(default)]
    pub narrowed: bool,
    pub runs: u64,
    pub passed: u64,
    pub failed: u64,
    pub not_run: u64,
    pub interrupted: u64,
    /// Sum of the whole times of every command in the bucket.
    pub whole_ms: u64,
    /// Sums of the parts, without the commands that `parts_unknown` counts.
    pub waited_ms: u64,
    pub built_ms: u64,
    pub tested_ms: u64,
    pub parts_unknown: u64,
    /// Test cases run (passed + failed + skipped + not run, from each target's own counts),
    /// without the commands that `tests_unknown` counts.
    pub tests: u64,
    pub tests_unknown: u64,
    /// Targets that used an earlier pass, and the time that saved, without the targets
    /// `saved_unknown` counts.
    pub reused: u64,
    pub saved_ms: u64,
    pub saved_unknown: u64,
    /// Processor time of every target, without the commands `cpu_unknown` counts.
    pub cpu_ms: u64,
    pub cpu_unknown: u64,
    /// The largest memory one command was granted, and the largest peak one target reached.
    /// `None`: no command in the bucket recorded it. Peaks of commands at the same time are
    /// never added up, so these are "at most" numbers.
    pub reserved_most: Option<u64>,
    pub reserved_unknown: u64,
    pub peak_most: Option<u64>,
    pub peak_unknown: u64,
    /// Commands whose wait was for memory (wait_kind memory, floor, cgroup, share-memory,
    /// pressure).
    pub waited_memory: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StarterSums {
    /// 1, 7, 30 or 92: today, or today and the days before it.
    pub days: u32,
    pub starter: String,
    /// `false`: the starter's full runs only; `true`: every run, narrowed ones included. Each
    /// range and starter comes once of each, because sessions and medians cannot be added up.
    #[serde(default)]
    pub narrowed: bool,
    pub runs: u64,
    pub failed: u64,
    /// Distinct agent sessions, and the runs that have one. `None` when no run recorded one.
    pub sessions: Option<u64>,
    pub runs_in_sessions: u64,
    /// About the median time between two runs of one session that follow each other: the middle
    /// of the bucket it falls in, within a tenth of the true median.
    pub gap_ms: Option<u64>,
    /// The median number of runs from a failed run to the next passed one, the pass included, in
    /// the same session and project. `None` when no failed run was followed by a pass.
    pub to_green: Option<f64>,
    /// Runs whose arguments ask for everything (`--all`), for `--no-cache`, and runs whose
    /// arguments were not recorded.
    pub everything: u64,
    pub no_cache: u64,
    pub args_unknown: u64,
    /// Runs that followed a passed run of the same session, project, commit and arguments.
    pub same_again: u64,
}
