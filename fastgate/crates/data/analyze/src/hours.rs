//! Where the time of many runs went, by one thing they have: their project, a day, who started
//! them. Each row holds the same numbers, so two answers by different things can stand side by side.

use crate::numbers::{Bytes, Cost, Stage, Time, share, stages, written};
use crate::summary::{OfTarget, groups, targets};
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::{Day, Offset};
use fastgate_analytics::outcome;
use serde::Serialize;
use std::cmp::Reverse;
use std::time::Duration;

const HOUR_MS: i64 = 60 * 60 * 1000;
const MINUTE_MS: i64 = 60 * 1000;

/// What the rows are of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    Project,
    Target,
    Command,
    Worktree,
    Starter,
    /// One session of an agent.
    Session,
    Day,
    /// The hour of the day, all days together.
    Hour,
}

/// The local clock over the time of the runs, because a day and an hour are local ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clock {
    /// Every day of the runs, oldest first.
    pub days: Vec<Day>,
    /// How far the clock was ahead of UTC, oldest first.
    pub offsets: Vec<Offset>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Hours {
    pub by: By,
    /// Of all the runs.
    pub cost: Cost,
    /// The rows by time from command to verdict, the most first. Days and hours of the day are in
    /// their own order. Empty by target.
    pub rows: Vec<Row>,
    /// The same by target: their time from start to end. Empty by anything else, because a run has
    /// one day and one starter, and can have many targets.
    pub targets: Vec<OfTarget>,
    /// How many rows there are, listed or not.
    pub in_all: usize,
}

/// The runs that have one thing in common.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub what: What,
    pub runs: usize,
    pub failed: usize,
    /// Of the time of all the runs.
    pub share: Option<f64>,
    pub cost: Cost,
    pub stages: Vec<Stage>,
    /// The bytes that their targets wrote.
    pub written: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct What {
    /// `None` when the runs do not say it.
    pub name: Option<String>,
    /// Which session of the agent that `name` is. `None` by anything else, for a starter that is no
    /// agent, and when it was not recorded.
    pub session: Option<String>,
}

/// Where the time of these runs went, with at most `top` rows: of one target when `only` names it.
pub fn hours(runs: &[&Command], by: By, clock: &Clock, only: Option<&str>, top: usize) -> Hours {
    let cost = Cost::of(runs.iter().copied());
    let (rows, targets, in_all) = match by {
        By::Target => {
            let (targets, in_all) = targets(runs, only, top);
            (Vec::new(), targets, in_all)
        }
        _ => {
            let (rows, in_all) = rows(runs, by, clock, top);
            (rows, Vec::new(), in_all)
        }
    };
    Hours {
        by,
        cost,
        rows,
        targets,
        in_all,
    }
}

fn rows(runs: &[&Command], by: By, clock: &Clock, top: usize) -> (Vec<Row>, usize) {
    let whole = |runs: &[&Command]| -> Duration { runs.iter().map(|run| run.whole).sum() };
    let all = whole(runs);
    let mut groups: Vec<_> = groups(runs, |run| what(run, by, clock))
        .into_iter()
        .collect();
    let in_all = groups.len();
    match by {
        // The last days, as every view of days has them.
        By::Day => drop(groups.drain(..in_all.saturating_sub(top))),
        _ => {
            groups.sort_by_key(|(_, runs)| Reverse(whole(runs)));
            groups.truncate(top);
        }
    }
    if by == By::Hour {
        groups.sort_by(|a, b| a.0.cmp(&b.0));
    }
    let row = |(what, runs): (What, Vec<&Command>)| {
        let of = || runs.iter().copied();
        Row {
            what,
            runs: runs.len(),
            failed: of().filter(|r| r.result() == outcome::FAILED).count(),
            share: share(whole(&runs), all),
            cost: Cost::of(of()),
            stages: stages(of()),
            written: Bytes::of(of().flat_map(|run| run.targets.iter().map(written))),
        }
    };
    (groups.into_iter().map(row).collect(), in_all)
}

fn what(run: &Command, by: By, clock: &Clock) -> What {
    let (kind, agent, session) = run.started_by.parts();
    let name = match by {
        By::Project => Some(run.project.clone()),
        By::Command => Some(run.command.clone()),
        By::Worktree => Some(run.worktree.clone()).filter(|path| !path.is_empty()),
        By::Starter | By::Session => Some(agent.unwrap_or(kind).to_owned()),
        By::Day => clock.day(run.started_ms),
        By::Hour => clock.hour(run.started_ms),
        // A run has no one target, so `hours` asks for none here.
        By::Target => None,
    };
    What {
        name,
        session: session.filter(|_| by == By::Session).map(str::to_owned),
    }
}

impl Clock {
    fn day(&self, ms: i64) -> Option<String> {
        let next = self.days.partition_point(|day| day.from_ms <= ms);
        Some(self.days.get(next.checked_sub(1)?)?.name.clone())
    }

    /// `09:00` for the hour from nine to ten.
    fn hour(&self, ms: i64) -> Option<String> {
        let next = self.offsets.partition_point(|offset| offset.from_ms <= ms);
        let ahead = self.offsets.get(next.checked_sub(1)?)?.minutes;
        let local = ms.saturating_add(i64::from(ahead) * MINUTE_MS);
        Some(format!(
            "{:02}:00",
            local.div_euclid(HOUR_MS).rem_euclid(24)
        ))
    }
}

/// How much of the time was neither waiting nor building nor testing: getting ready and finishing.
pub fn rest(stages: &[Stage]) -> Time {
    let of = |name: &str| stages.iter().find(|stage| stage.stage == name);
    let both = ["ready", "finished"].map(|name| of(name).and_then(|stage| stage.time.total()));
    Time::of(both)
}
