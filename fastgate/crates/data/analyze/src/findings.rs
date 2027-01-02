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
mod few_threads;
mod refused;
mod slower;
pub(crate) mod unopened;
mod waits;

use crate::numbers::millis;
use crate::summary::groups;
pub(crate) use again::{Both, both_ways, red_cases, repeats};
pub(crate) use cause::{Met, met};
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::insights::{Most, track};
use fastgate_analytics::local_time::Day;
use fastgate_base::format::duration;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::Duration;

/// How many findings the answer about many runs has at most.
pub const MOST: usize = 5;
/// The minimum fraction for timing advice. A check with conflicting results always matters.
const WORTH: u32 = 100;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Findings {
    /// The one with the most hours first.
    pub first: Vec<Finding>,
    /// How many more there are, each with fewer hours.
    pub more: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub rule: Rule,
    pub project: String,
    /// The target it is about and its kind, such as `test` or `lint`. Both are `None` for what is
    /// not about one target, and the kind also for a red cause, which names the target alone.
    pub target: Option<String>,
    pub kind: Option<String>,
    /// What it cost, from command to verdict, added up over its runs.
    pub time_ms: u64,
    /// How many runs it counts time of.
    pub runs: usize,
    /// How much of the time the findings before this one can count too, at most.
    pub counted_before_ms: u64,
    /// In a few words what was found, its target first, for a list that shows the time beside it.
    pub title: String,
    pub message: String,
    pub evidence: String,
    pub sure: Sure,
    /// What the time is, and what the records do not say of it.
    pub why: String,
    /// Most of the time alone at the end came from runs of selected files or tests.
    #[serde(skip)]
    pub(crate) mostly_filtered: bool,
    #[serde(skip)]
    pub next: Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    SetsTheEnd,
    WaitedForThreads,
    WaitedForMemory,
    FewThreads,
    NeverReused,
    SameCause,
    RedAndGreen,
    GotSlower,
    Repeated,
    UnopenedRecipe,
    NeverCounts,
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

impl Sure {
    pub fn word(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::AtMost => "at most",
            Self::Likely => "likely",
        }
    }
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

/// The target a finding is about. A lint unit and a test target can have one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct About<'a> {
    pub(crate) kind: &'a str,
    pub(crate) target: &'a str,
}

impl<'a> About<'a> {
    fn of(target: &'a TargetCost) -> Self {
        Self {
            kind: &target.kind,
            target: &target.target,
        }
    }
}

impl std::fmt::Display for About<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.kind {
            // Nearly all are tests, and a red cause does not know its kind.
            "test" | "" => f.write_str(self.target),
            kind => write!(f, "{} ({kind})", self.target),
        }
    }
}

/// What a rule found, before the findings are put in order.
struct Found<'a> {
    rule: Rule,
    about: Option<About<'a>>,
    claims: Vec<Claim<'a>>,
    title: String,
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

/// What the rules find in these runs, oldest first, with at most `most` findings told. `days` are
/// the local days of the runs.
pub fn findings(runs: &[&Command], days: &[Day], most: usize) -> Findings {
    ranked(runs, days, most, false)
}

/// Improve keeps the findings that name their cause even below the summary's time threshold.
pub fn for_improve(runs: &[&Command], days: &[Day]) -> Findings {
    ranked(runs, days, usize::MAX, true)
}

/// What every rule finds in the runs of one project.
fn of_project<'a>(runs: &[&'a Command], days: &[Day], improve: bool) -> Vec<Found<'a>> {
    let refused = refused::found(runs, days, improve);
    // Both would be about the same runs, and this one knows what keeps the passes away.
    let mut again = again::found(runs);
    again.retain(|found| {
        found.rule != Rule::NeverReused || refused.iter().all(|other| other.about != found.about)
    });
    let found = [
        ends::found(runs),
        waits::found(runs),
        again,
        refused,
        cause::found(runs),
        slower::found(runs, days),
        unopened::found(runs, improve),
    ];
    let narrow = improve.then(|| few_threads::found(runs)).flatten();
    found.into_iter().flatten().chain(narrow).collect()
}

fn ranked(runs: &[&Command], days: &[Day], most: usize, improve: bool) -> Findings {
    let mut all: Vec<(String, Found<'_>)> = Vec::new();
    for (project, runs) in groups(runs, |run| run.project.clone()) {
        let found = of_project(&runs, days, improve).into_iter();
        all.extend(found.map(|found| (project.clone(), found)));
    }
    let whole: Duration = runs.iter().map(|run| run.whole).sum();
    all.retain(|(_, found)| {
        let time = found.time();
        if improve
            && matches!(
                found.rule,
                Rule::UnopenedRecipe | Rule::NeverCounts | Rule::FewThreads
            )
        {
            return millis(time) > 0;
        }
        found.rule == Rule::RedAndGreen || !time.is_zero() && time >= whole / WORTH
    });
    all.sort_by_cached_key(|(project, found)| {
        let about = found
            .about
            .map(|a| (a.kind.to_owned(), a.target.to_owned()));
        let what = (project.clone(), found.rule, about, found.title.clone());
        (Reverse(found.time()), what)
    });
    let more = all.len().saturating_sub(most);
    all.truncate(most);
    let mut counted = HashMap::new();
    let first = all.into_iter();
    Findings {
        first: first.map(|found| told(found, &mut counted)).collect(),
        more,
    }
}

/// The time of each part of a run that earlier findings count.
type Counted<'a> = HashMap<(&'a str, Part), Duration>;

fn told<'a>((project, mut found): (String, Found<'a>), counted: &mut Counted<'a>) -> Finding {
    let mut before = Duration::ZERO;
    let mut total = Duration::ZERO;
    let mut filtered = Duration::ZERO;
    for claim in &found.claims {
        total += claim.time;
        if claim.run.filter.is_some() {
            filtered += claim.time;
        }
        let part = counted.entry((&claim.run.id, claim.part)).or_default();
        before = before.saturating_add(claim.time.min(*part));
        *part = part.saturating_add(claim.time);
    }
    let mostly_filtered = found.rule == Rule::SetsTheEnd && filtered > total / 2;
    if mostly_filtered {
        ends::explain_filter(&mut found, filtered, total);
    }
    let time = millis(total);
    Finding {
        mostly_filtered,
        rule: found.rule,
        project,
        target: found.about.map(|about| about.target.to_owned()),
        kind: (found.about.map(|about| about.kind))
            .filter(|kind| !kind.is_empty())
            .map(str::to_owned),
        time_ms: time,
        runs: found.claims.len(),
        counted_before_ms: millis(before),
        title: found.title,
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

/// ` since 2026-12-27`, the local day of that moment. Empty when no such day is given.
pub(crate) fn since(days: &[Day], at_ms: i64) -> String {
    let day = days
        .iter()
        .find(|day| (day.from_ms..day.until_ms).contains(&at_ms));
    day.map_or_else(String::new, |day| format!(" since {}", day.name))
}

/// The ID to ask about the run with.
fn id(run: &Command) -> String {
    run.short_id.clone().unwrap_or_else(|| run.id.clone())
}

/// What the suggestions about a target can win back, by the same rules as the findings.
pub struct TargetCosts<'a> {
    ends: ends::Ends<'a>,
}

impl<'a> TargetCosts<'a> {
    /// Over the runs of one project, oldest first.
    pub fn of(runs: &[&'a Command]) -> Self {
        Self {
            ends: ends::Ends::of(runs),
        }
    }

    /// How much earlier the runs would have ended at most without the target of this kind. `None`
    /// when it did not run in them, or none of them says when.
    pub fn at_the_end(&self, kind: &str, target: &str) -> Option<Duration> {
        self.at_the_end_by(kind, target, Duration::MAX.into())
    }

    /// The same when a change wins no more than `most` of one run.
    pub(crate) fn at_the_end_by(&self, kind: &str, target: &str, most: Most) -> Option<Duration> {
        if kind != track::GATE {
            return self.ends.time(About { kind, target }, most);
        }
        // A suggestion about a whole run knows the names of what it ran and not their kinds.
        let named = self.ends.abouts().filter(|about| about.target == target);
        named.filter_map(|about| self.ends.time(about, most)).max()
    }
}
