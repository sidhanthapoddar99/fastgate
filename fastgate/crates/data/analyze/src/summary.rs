//! Many runs in one answer: the three numbers, where the time went, how the runs ended, what they
//! waited for, and the targets and runs that took the most.

use crate::filter::Filter;
use crate::numbers::{self, Cost, Stage, Time, core_of, core_time, millis, past_wait, stages};
use fastgate_analytics::commands::{Command, Phases, TargetCost};
use fastgate_analytics::outcome;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Duration;

/// The runs an answer was made from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Read {
    pub runs: usize,
    /// The one with the most runs first.
    pub projects: Vec<OfProject>,
    /// When the first and the last of them started.
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    pub lacking: Lacking,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfProject {
    pub project: String,
    pub runs: usize,
}

/// How many of the runs lack a number, so no sum is read as more than it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Lacking {
    /// Where their time went.
    pub stages: usize,
    /// The processor time of a target.
    pub core: usize,
    /// The threads they were granted.
    pub threads: usize,
}

impl Read {
    pub fn of(runs: &[&Command]) -> Self {
        let mut projects: Vec<OfProject> = groups(runs, |run| run.project.clone())
            .into_iter()
            .map(|(project, runs)| OfProject {
                project,
                runs: runs.len(),
            })
            .collect();
        projects.sort_by_key(|p| std::cmp::Reverse(p.runs));
        let lacks = |lacks: &dyn Fn(&Command) -> bool| runs.iter().filter(|r| lacks(r)).count();
        Self {
            runs: runs.len(),
            projects,
            first_ms: runs.iter().map(|r| r.started_ms).min(),
            last_ms: runs.iter().map(|r| r.started_ms).max(),
            lacking: Lacking {
                stages: lacks(&|r| r.parts.is_err()),
                core: lacks(&|r| core_of(r).unknown() > 0),
                threads: lacks(&|r| r.grant_threads.is_none() && !r.targets.is_empty()),
            },
        }
    }
}

/// The runs by what `key` gives for each.
pub(crate) fn groups<'a, K: Ord>(
    runs: &[&'a Command],
    key: impl Fn(&Command) -> K,
) -> BTreeMap<K, Vec<&'a Command>> {
    let mut groups: BTreeMap<K, Vec<&'a Command>> = BTreeMap::new();
    for run in runs {
        groups.entry(key(run)).or_default().push(run);
    }
    groups
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Summary {
    pub cost: Cost,
    pub stages: Vec<Stage>,
    /// What the runs waited for, the longest first.
    pub waits: Vec<Wait>,
    /// How the runs ended, the most first.
    pub results: Vec<OfResult>,
    /// The targets that ran the longest, first. Targets of one run work side by side, so their
    /// times add up to more than the runs took.
    pub targets: Vec<OfTarget>,
    /// How many targets there are, listed or not.
    pub targets_in_all: usize,
    /// The runs that took the longest, first.
    pub longest: Vec<RunRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Wait {
    /// The queue's own word for the reason that held a run the longest. `None`: not recorded.
    pub kind: Option<String>,
    pub runs: usize,
    pub time: Time,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfResult {
    pub result: &'static str,
    pub runs: usize,
    pub time: Time,
}

/// What one target of one project cost over all the runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct OfTarget {
    pub project: String,
    /// `test`, or the gate's step: `lint`, `typecheck` or `check`. `None` for a target whose
    /// every pass was reused.
    pub kind: Option<String>,
    pub target: String,
    /// How often it ran, its earlier pass was reused, and it failed.
    pub ran: usize,
    pub reused: usize,
    pub failed: usize,
    /// From its start to its end, over the times it ran.
    pub time: Time,
    /// Of that, for the build of another command, and for a build of its run that served it too.
    pub waited: Time,
    pub built: Time,
    pub tested: Time,
    pub core: Time,
    /// The most memory it took at once in any run.
    pub peak_bytes: Option<u64>,
}

/// One run in a list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunRow {
    /// Its short ID. `None` in an export that was made before short IDs.
    pub short_id: Option<String>,
    pub run_id: String,
    pub project: String,
    pub command: String,
    pub args: Option<Vec<String>>,
    pub result: &'static str,
    pub started_ms: i64,
    pub whole_ms: u64,
    pub waited_ms: Option<u64>,
}

impl RunRow {
    pub(crate) fn of(run: &Command) -> Self {
        let waited = past_wait(run).map(|past| run.whole.saturating_sub(past));
        Self {
            short_id: run.short_id.clone(),
            run_id: run.id.clone(),
            project: run.project.clone(),
            command: run.command.clone(),
            args: run.args.clone(),
            result: run.result(),
            started_ms: run.started_ms,
            whole_ms: millis(run.whole),
            waited_ms: waited.map(millis),
        }
    }
}

/// The answer about these runs, which `filter` kept, with at most `top` rows in a list.
pub fn summary(runs: &[&Command], filter: &Filter, top: usize) -> Summary {
    let mut targets = targets(runs, filter.target.as_deref());
    let targets_in_all = targets.len();
    targets.truncate(top);
    let mut longest = runs.to_vec();
    longest.sort_by_key(|run| std::cmp::Reverse(run.whole));
    Summary {
        cost: Cost::of(runs.iter().copied()),
        stages: stages(runs.iter().copied()),
        waits: waits(runs),
        results: results(runs),
        targets,
        targets_in_all,
        longest: longest.into_iter().take(top).map(RunRow::of).collect(),
    }
}

fn waits(runs: &[&Command]) -> Vec<Wait> {
    let waited = |run: &Command| run.parts.as_ref().map_or(Duration::ZERO, |p| p.waited);
    let held: Vec<&Command> = (runs.iter().copied())
        .filter(|run| !waited(run).is_zero())
        .collect();
    let mut waits: Vec<Wait> = groups(&held, |run| run.wait_kind.clone())
        .into_iter()
        .map(|(kind, runs)| Wait {
            kind,
            runs: runs.len(),
            time: Time::of(runs.iter().map(|run| Some(waited(run)))),
        })
        .collect();
    waits.sort_by_key(|wait| std::cmp::Reverse(wait.time.total()));
    waits
}

fn results(runs: &[&Command]) -> Vec<OfResult> {
    let mut results: Vec<OfResult> = groups(runs, Command::result)
        .into_iter()
        .map(|(result, runs)| OfResult {
            result,
            runs: runs.len(),
            time: Time::of(runs.iter().map(|run| Some(run.whole))),
        })
        .collect();
    results.sort_by_key(|result| std::cmp::Reverse(result.runs));
    results
}

/// Every target, or only the one asked for, by the time it ran.
fn targets(runs: &[&Command], only: Option<&str>) -> Vec<OfTarget> {
    let asked = |target: &str| only.is_none_or(|only| only == target);
    let mut found: BTreeMap<(&str, &str), OfTarget> = BTreeMap::new();
    for run in runs {
        for target in run.targets.iter().filter(|t| asked(&t.target)) {
            let row = found.entry((&run.project, &target.target)).or_default();
            row.kind = Some(target.kind.clone());
            row.add(target);
        }
        for reused in run.reused.iter().filter(|r| asked(&r.target)) {
            let row = found.entry((&run.project, &reused.target)).or_default();
            row.reused += 1;
        }
    }
    let mut rows: Vec<OfTarget> = found
        .into_iter()
        .map(|((project, target), row)| OfTarget {
            project: project.to_owned(),
            target: target.to_owned(),
            ..row
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.time.total()));
    rows
}

impl OfTarget {
    fn add(&mut self, target: &TargetCost) {
        self.ran += 1;
        self.failed += usize::from(target.status == outcome::FAILED);
        self.time.add(Some(target.wall));
        let phase = |phase: fn(&Phases) -> Option<Duration>| numbers::phase(target, phase);
        let waited = phase(|p| p.lock_wait).zip(numbers::build_wait(target));
        self.waited
            .add(waited.map(|(lock, build)| lock.saturating_add(build)));
        self.built.add(phase(|p| p.build));
        self.tested.add(phase(|p| p.test));
        self.core.add(core_time(target));
        self.peak_bytes = self.peak_bytes.max(target.peak_bytes);
    }
}
