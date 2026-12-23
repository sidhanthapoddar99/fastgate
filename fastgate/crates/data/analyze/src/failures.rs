//! What went red: each cause once with all its runs, and the targets that were red and green in one
//! state.

use crate::findings::{both_ways, met, red_cases};
use crate::numbers::{Time, past_wait};
use crate::summary::{RunRow, groups};
use fastgate_analytics::commands::Command;
use fastgate_analytics::outcome;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failures {
    /// How many runs failed, and how many could not run or be judged.
    pub failed: usize,
    pub not_run: usize,
    /// What both took after their wait in line.
    pub time: Time,
    /// How many of both name no cause.
    pub without_cause: usize,
    /// The causes that took the most time and those that the most runs met, the most time first.
    pub causes: Vec<Met>,
    pub causes_in_all: usize,
    /// How many causes one run alone met.
    pub met_once: usize,
    /// The targets that were red and green in one state, by the time of the red ones.
    pub both_ways: Vec<BothWays>,
    pub both_ways_in_all: usize,
    /// How many runs with targets there are, and how many of them do not say in what state they
    /// ran.
    pub with_targets: usize,
    pub without_state: usize,
}

/// One cause, with every run that met it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Met {
    pub project: String,
    /// Empty for what failed before any target.
    pub target: String,
    pub runs: usize,
    /// What these runs took after their wait in line. A run with several causes counts for each.
    pub time: Time,
    /// How many cases met it, as far as the runs name them, and the first by name.
    pub cases: usize,
    pub case: Option<String>,
    /// How many worktrees it was met in. `None` when a run does not say its own.
    pub worktrees: Option<usize>,
    pub first: RunRow,
    pub last: RunRow,
    /// `file:line:column`, where it was met first.
    pub location: Option<String>,
    pub cause: Vec<String>,
}

/// A target that was red and green for the same command in the same worktree at the same commit,
/// with no newer uncommitted file and no change that a run itself found. Nobody recorded whether a file was reverted or deleted.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BothWays {
    pub project: String,
    pub kind: String,
    pub target: String,
    /// In how many states it was both.
    pub states: usize,
    /// How often it was red and how often green in them.
    pub red: usize,
    pub green: usize,
    /// What the target took in its red runs, from its start to its end.
    pub time: Time,
    /// How many cases were red in them, and the one that was in the most runs.
    pub cases: usize,
    pub case: Option<String>,
    pub case_runs: usize,
    /// The last red run.
    pub last: RunRow,
}

/// The answer about these runs, oldest first, of one target when `only` names it, with at most
/// `top` rows by time and `top` rows by runs.
pub fn failures(runs: &[&Command], only: Option<&str>, top: usize) -> Failures {
    let ended = |how: &str| runs.iter().filter(|run| run.result() == how).count();
    let red = || (runs.iter()).filter(|run| is_red(run));
    let with_targets: Vec<&Command> = (runs.iter().copied())
        .filter(|run| !run.targets.is_empty())
        .collect();
    let mut causes = Vec::new();
    let (mut both, mut without_state) = (Vec::new(), 0);
    for runs in groups(runs, |run| run.project.clone()).values() {
        let met = met(runs).into_iter();
        causes.extend(met.filter_map(|met| {
            let target = &met.failed.cause.target;
            only.is_none_or(|only| only == target)
                .then(|| Met::of(&met))?
        }));
    }
    for runs in groups(&with_targets, |run| run.project.clone()).values() {
        let (targets, unstated) = both_ways(runs);
        without_state += unstated;
        let asked = targets.into_iter();
        let asked = asked.filter(|((_, target), _)| only.is_none_or(|only| only == *target));
        both.extend(asked.filter_map(|(about, states)| BothWays::of(about, &states)));
    }
    let (causes_in_all, both_ways_in_all) = (causes.len(), both.len());
    let met_once = causes.iter().filter(|cause| cause.runs == 1).count();
    both.sort_by_key(|both| Reverse(both.time.total()));
    both.truncate(top);
    Failures {
        failed: ended(outcome::FAILED),
        not_run: ended(outcome::NOT_RUN),
        time: Time::of(red().map(|run| past_wait(run))),
        without_cause: red().filter(|run| !names_a_cause(run)).count(),
        causes: most(causes, top),
        causes_in_all,
        met_once,
        both_ways: both,
        both_ways_in_all,
        with_targets: with_targets.len(),
        without_state,
    }
}

fn is_red(run: &Command) -> bool {
    [outcome::FAILED, outcome::NOT_RUN].contains(&run.result())
}

fn names_a_cause(run: &Command) -> bool {
    (run.failures.iter()).any(|failed| crate::story::known_key(failed, run).is_some())
}

/// So many causes by their time and so many by their runs, each once, the most time first.
fn most(mut causes: Vec<Met>, top: usize) -> Vec<Met> {
    let time = |met: &Met| Reverse(met.time.total());
    causes.sort_by_key(|met| (Reverse(met.runs), time(met)));
    let mut by_time: Vec<usize> = (0..causes.len()).collect();
    by_time.sort_by_key(|at| time(&causes[*at]));
    let by_time: BTreeSet<usize> = by_time.into_iter().take(top).collect();
    let listed = |at: usize| at < top || by_time.contains(&at);
    let mut listed: Vec<Met> = (causes.into_iter().enumerate())
        .filter_map(|(at, met)| listed(at).then_some(met))
        .collect();
    listed.sort_by_key(time);
    listed
}

impl Met {
    fn of(met: &crate::findings::Met<'_>) -> Option<Self> {
        let (first, last) = (met.runs.first()?, met.runs.last()?);
        let worktrees: BTreeSet<&str> = met.runs.iter().map(|run| run.worktree.as_str()).collect();
        Some(Self {
            project: first.project.clone(),
            target: met.failed.cause.target.clone(),
            runs: met.runs.len(),
            time: Time::of(met.runs.iter().map(|run| past_wait(run))),
            cases: met.cases.len(),
            case: met.cases.first().map(|case| (*case).to_owned()),
            worktrees: (!worktrees.contains("")).then_some(worktrees.len()),
            first: RunRow::of(first),
            last: RunRow::of(last),
            location: met.failed.cause.location.clone(),
            cause: met.failed.cause.lines.clone(),
        })
    }
}

impl BothWays {
    fn of((kind, target): (&str, &str), states: &[crate::findings::Both<'_>]) -> Option<Self> {
        let red: Vec<&Command> = states.iter().flat_map(|both| both.red.clone()).collect();
        let last = red.iter().max_by_key(|run| run.started_ms)?;
        let (cases, most) = red_cases(target, &red);
        let took = |run: &&Command| -> Option<Duration> {
            let mut of = run.targets.iter();
            let target = of.find(|t| t.target == target && t.kind == kind);
            target.map(|target| target.wall)
        };
        Some(Self {
            project: last.project.clone(),
            kind: kind.to_owned(),
            target: target.to_owned(),
            states: states.len(),
            red: red.len(),
            green: states.iter().map(|both| both.green).sum(),
            time: Time::of(red.iter().map(took)),
            cases,
            case: most.map(|(case, _)| case.to_owned()),
            case_runs: most.map_or(0, |(_, runs)| runs),
            last: RunRow::of(last),
        })
    }
}
