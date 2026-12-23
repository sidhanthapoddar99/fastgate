//! What is worth doing about the time of some runs: each rule finds what cost hours that a change
//! could win back, and the findings stand in the order of those hours.
//!
//! Every hour here is one from a command to its verdict, so two findings can be compared. Each rule
//! says of which runs it counts how much, apart for the wait in line and for the rest, and the
//! hours of a finding are the sum of that. So an hour that two findings count is seen, and the
//! later one says how many of its hours the ones before it have.

mod again;
mod cause;
mod ends;
mod slower;
mod waits;

use crate::numbers::millis;
use crate::summary::groups;
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::Day;
use fastgate_base::format::duration;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Duration;

/// How many findings an answer has at most.
pub const MOST: usize = 5;
/// One part in so many of the time of all the runs is the least that is worth a line.
const WORTH: u32 = 100;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Findings {
    /// The one with the most hours first, at most [`MOST`].
    pub first: Vec<Finding>,
    /// How many more there are, each with fewer hours. One below a hundredth of the time of the
    /// runs is none.
    pub more: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub rule: Rule,
    pub project: String,
    /// `None` for what is not about one target.
    pub target: Option<String>,
    /// What it cost, from command to verdict, added up over its runs.
    pub time_ms: u64,
    /// How many runs it counts time of.
    pub runs: usize,
    /// How much of the time the findings before this one can count too, at most.
    pub counted_before_ms: u64,
    pub message: String,
    pub evidence: String,
    pub sure: Sure,
    /// What the time is, and what the records do not say of it.
    pub why: String,
    #[serde(skip)]
    pub next: Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    SetsTheEnd,
    WaitedForThreads,
    WaitedForMemory,
    ThreadsUnused,
    MemoryUnused,
    NeverReused,
    SameCause,
    RedAndGreen,
    GotSlower,
    Repeated,
}

/// How sure the time of a finding is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sure {
    /// So much time went there.
    Measured,
    /// No change to what the finding names can win back more.
    AtMost,
    /// Worked out from records that do not say it themselves.
    Likely,
}

/// What shows more of a finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// The runs of a target, which can be one of another project.
    Target { project: String, target: String },
    /// A target over time.
    Trend(String),
    /// One run, by the ID to ask with.
    Run(String),
    /// Why a target ran in a run, though it had passed.
    Why { target: String, run: String },
}

/// The two parts of a run's time. No hour is in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    InLine,
    PastTheWait,
}

/// So much of one part of a run counts for a finding, which has at most one claim on each run.
struct Claim<'a> {
    run: &'a Command,
    part: Part,
    time: Duration,
}

/// What a rule found, before the findings are put in order.
struct Found<'a> {
    rule: Rule,
    target: Option<String>,
    claims: Vec<Claim<'a>>,
    /// What it says, once the time is known.
    message: Box<dyn Fn(&str) -> String + 'a>,
    evidence: String,
    sure: Sure,
    why: String,
    next: Next,
}

impl Found<'_> {
    fn time(&self) -> Duration {
        self.claims.iter().map(|claim| claim.time).sum()
    }
}

/// What the rules find in these runs, oldest first. `machine` are all runs of the same time, also
/// those that the answer is not about, because every run shares the threads and the memory. `days`
/// are the local days of the runs.
pub fn findings(runs: &[&Command], machine: &[&Command], days: &[Day]) -> Findings {
    let mut all: Vec<(String, Found<'_>)> = Vec::new();
    for (project, runs) in groups(runs, |run| run.project.clone()) {
        let found = [
            ends::found(&runs),
            waits::found(&runs, machine),
            again::found(&runs),
            cause::found(&runs),
            slower::found(&runs, days),
        ];
        let found = found.into_iter().flatten();
        all.extend(found.map(|found| (project.clone(), found)));
    }
    let whole: Duration = runs.iter().map(|run| run.whole).sum();
    all.retain(|(_, found)| !found.time().is_zero() && found.time() >= whole / WORTH);
    all.sort_by_cached_key(|(project, found)| {
        let what = (project.clone(), found.rule, found.target.clone());
        (Reverse(found.time()), what)
    });
    let more = all.len().saturating_sub(MOST);
    all.truncate(MOST);
    let mut counted = HashMap::new();
    let first = all.into_iter();
    Findings {
        first: first.map(|found| told(found, &mut counted)).collect(),
        more,
    }
}

/// The time of each part of a run that earlier findings count.
type Counted<'a> = HashMap<(&'a str, Part), Duration>;

fn told<'a>((project, found): (String, Found<'a>), counted: &mut Counted<'a>) -> Finding {
    let mut before = Duration::ZERO;
    for claim in &found.claims {
        let part = counted.entry((&claim.run.id, claim.part)).or_default();
        before = before.saturating_add(claim.time.min(*part));
        *part = part.saturating_add(claim.time);
    }
    let time = millis(found.time());
    Finding {
        rule: found.rule,
        project,
        target: found.target,
        time_ms: time,
        runs: found.claims.len(),
        counted_before_ms: millis(before),
        message: (found.message)(&duration(time)),
        evidence: found.evidence,
        sure: found.sure,
        why: found.why,
        next: found.next,
    }
}

/// `1 run`, `2 runs`.
fn count(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn said(time: Duration) -> String {
    duration(millis(time))
}

/// The ID to ask about the run with.
fn id(run: &Command) -> String {
    run.short_id.clone().unwrap_or_else(|| run.id.clone())
}

/// What the suggestions about a target can win back, by the same rules as the findings.
pub struct TargetCosts<'a> {
    runs: Vec<&'a Command>,
    ends: ends::Ends<'a>,
    days: &'a [Day],
}

impl<'a> TargetCosts<'a> {
    /// Over the runs of one project, oldest first, with their local days.
    pub fn of(runs: Vec<&'a Command>, days: &'a [Day]) -> Self {
        Self {
            ends: ends::Ends::of(&runs),
            runs,
            days,
        }
    }

    /// How much earlier the runs would have ended at most without the target. `None` when it did
    /// not run in them, or none of them says when.
    pub fn at_the_end(&self, target: &str) -> Option<Duration> {
        self.ends.time(target)
    }

    /// What it cost that the target is slower than it was. `None` when it clearly is not.
    pub fn got_slower(&self, target: &str) -> Option<Duration> {
        let grown = slower::growths(&self.runs, target, self.days);
        let times = grown.iter().map(slower::Growth::time);
        (!grown.is_empty()).then(|| times.sum())
    }
}
