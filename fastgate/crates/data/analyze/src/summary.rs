//! Many runs in one answer: the three numbers, where the time went, how the runs ended, what they
//! waited for, and the targets and runs that took the most.

use crate::compare::{Sample, Side, Sides, is_whole_and_green};
use crate::filter::Filter;
use crate::numbers::{
    self, Bytes, Cost, Stage, Time, core_of, core_time, millis, past_wait, stages, written,
};
use fastgate_analytics::commands::{Command, Phases, TargetCost};
use fastgate_analytics::outcome;
use fastgate_base::written::Written;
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
    /// The targets of those runs that lack it. The sum of the core time leaves out so many, so a
    /// reader is shown this number and not the runs'.
    pub core_targets: u64,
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
                core_targets: runs.iter().map(|r| core_of(r).unknown()).sum(),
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
    /// What their checks wrote, and what caching kept off the SSD.
    pub written: Written,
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
    /// The wait of one run.
    pub each_ms: Side,
    pub longest_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfResult {
    pub result: &'static str,
    pub runs: usize,
    pub time: Time,
}

/// What one target of one project cost over all the runs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfTarget {
    pub project: String,
    /// `test`, or the gate's step: `lint`, `typecheck` or `check`. `None` for a target whose
    /// every pass was reused.
    pub kind: Option<String>,
    pub target: String,
    /// How often it started, its earlier pass was reused, and it failed.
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
    pub written: Bytes,
    /// The most memory it took at once in any run.
    pub peak_bytes: Option<u64>,
    pub whole: Whole,
}

/// What one run of a target took, over the runs of all its cases that were green.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Whole {
    pub runs: usize,
    #[serde(flatten)]
    pub sides: Sides,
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
    /// The command as it was typed, or the part of it that is kept.
    pub fn command(&self) -> String {
        match &self.args {
            Some(args) if args.is_empty() => self.command.clone(),
            Some(args) => format!("{} {}", self.command, args.join(" ")),
            None => format!("{} (its arguments are not kept)", self.command),
        }
    }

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
    let (targets, targets_in_all) = targets(runs, filter.target.as_deref(), top);
    let mut longest = runs.to_vec();
    longest.sort_by_key(|run| std::cmp::Reverse(run.whole));
    let mut wrote = Written::default();
    runs.iter().for_each(|run| wrote.add(&run.written()));
    Summary {
        cost: Cost::of(runs.iter().copied()),
        written: wrote,
        stages: stages(runs.iter().copied()),
        waits: waits(runs),
        results: results(runs),
        targets,
        targets_in_all,
        longest: longest.into_iter().take(top).map(RunRow::of).collect(),
    }
}

/// How long the run waited in line. Zero for a run that does not say it.
pub(crate) fn in_line(run: &Command) -> Duration {
    run.parts.as_ref().map_or(Duration::ZERO, |p| p.waited)
}

/// What the runs that waited in line waited for, the longest first.
pub(crate) fn waits(runs: &[&Command]) -> Vec<Wait> {
    let held: Vec<&Command> = (runs.iter().copied())
        .filter(|run| !in_line(run).is_zero())
        .collect();
    let mut waits: Vec<Wait> = groups(&held, |run| run.wait_kind.clone())
        .into_iter()
        .map(|(kind, runs)| Wait {
            kind,
            runs: runs.len(),
            time: Time::of(runs.iter().map(|run| Some(in_line(run)))),
            each_ms: Side::of((runs.iter()).map(|run| Some(in_line(run).as_secs_f64() * 1000.0))),
            longest_ms: (runs.iter())
                .map(|run| millis(in_line(run)))
                .max()
                .unwrap_or(0),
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

/// The sums over the times a target ran.
#[derive(Default)]
struct Ran<'a> {
    kind: Option<&'a str>,
    times: Vec<(&'a Command, &'a TargetCost)>,
    reused: usize,
}

/// The targets that ran the longest, or only the one asked for, and how many there are.
pub(crate) fn targets(runs: &[&Command], only: Option<&str>, top: usize) -> (Vec<OfTarget>, usize) {
    let asked = |target: &str| only.is_none_or(|only| only == target);
    let mut found: BTreeMap<(&str, &str), Ran<'_>> = BTreeMap::new();
    for run in runs {
        for target in run.targets.iter().filter(|t| asked(&t.target)) {
            let ran = found.entry((&run.project, &target.target)).or_default();
            ran.kind = Some(&target.kind);
            ran.times
                .extend((!target.wall.is_zero()).then_some((*run, target)));
        }
        for reused in run.reused.iter().filter(|r| asked(&r.target)) {
            let ran = found.entry((&run.project, &reused.target)).or_default();
            ran.reused += 1;
        }
    }
    let in_all = found.len();
    let time = |ran: &Ran<'_>| -> Duration { ran.times.iter().map(|(_, t)| t.wall).sum() };
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by_key(|(_, ran)| std::cmp::Reverse(time(ran)));
    found.truncate(top);
    let rows = found.into_iter();
    let rows = rows.map(|((project, target), ran)| OfTarget::of(project, target, &ran));
    (rows.collect(), in_all)
}

impl OfTarget {
    fn of(project: &str, target: &str, ran: &Ran<'_>) -> Self {
        let times = || ran.times.iter().map(|(_, target)| *target);
        let phase = |phase: fn(&Phases) -> Option<Duration>| {
            Time::of(times().map(|target| numbers::phase(target, phase)))
        };
        let whole: Vec<Sample> = (ran.times.iter())
            .filter(|(run, target)| is_whole_and_green(run, target))
            .map(|(_, target)| Sample::target(target))
            .collect();
        Self {
            project: project.to_owned(),
            kind: ran.kind.map(str::to_owned),
            target: target.to_owned(),
            ran: ran.times.len(),
            reused: ran.reused,
            failed: times().filter(|t| t.status == outcome::FAILED).count(),
            time: Time::of(times().map(|target| Some(target.wall))),
            waited: Time::of(times().map(numbers::known_waits)),
            built: phase(|p| p.build),
            tested: phase(|p| p.test),
            core: Time::of(times().map(core_time)),
            written: Bytes::of(times().map(written)),
            peak_bytes: times().filter_map(|target| target.peak_bytes).max(),
            whole: Whole {
                runs: whole.len(),
                sides: Sides::of(&whole),
            },
        }
    }
}
