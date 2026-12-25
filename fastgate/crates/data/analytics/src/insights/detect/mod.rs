//! Pure suggestions from measured project histories. These numbers never affect a verdict.

mod database;
mod last;
mod limits;
mod never_red;
mod setup;
mod shape;
mod signals;
mod split;

use super::{Database, MemorySample, TargetSettings};
use crate::commands::Waits;
use crate::timings::insights::Record;
use crate::timings::{Setup, TestTimes};
use fastgate_base::format::duration;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

#[cfg(test)]
mod tests;

const LONG_POLE: &str = "FG6910";
const LONG_TAIL: &str = "FG6911";
const CONCENTRATION: &str = "FG6912";
const IMBALANCE: &str = "FG6913";
const TREND: &str = "FG6914";
const VARIANCE: &str = "FG6915";
const LOGS: &str = "FG6916";
const MEMORY: &str = "FG6917";
const SPLIT: &str = "FG6918";
const SERVER: &str = "FG6919";
const SETUP: &str = "FG6920";
const LIMITS: &str = "FG6921";
const NEVER_RED: &str = "FG6922";

/// What following a suggestion wins, when the kept runs can tell its time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wins {
    /// Its target ends earlier.
    EarlierEnd,
    /// The same, by no more than [`most_wins`] in one run.
    AtMost,
    /// The same, and only in a run whose target ran into its time limit.
    Stopped,
    /// Its target is as fast as it was.
    OldTime,
}

/// What the suggestion of this code wins. `None` when no time of a run says it: the kept runs know
/// targets and not cases, and output or memory near its limit costs no time that they know.
pub fn wins(code: &str, subject: Option<&str>) -> Option<Wins> {
    match code {
        LONG_POLE if subject.is_some() => Some(Wins::AtMost),
        SERVER | SETUP => Some(Wins::AtMost),
        LONG_POLE | LONG_TAIL | CONCENTRATION | IMBALANCE | SPLIT | NEVER_RED => {
            Some(Wins::EarlierEnd)
        }
        // Which test ran into its limit is not known by a run's target.
        LIMITS if subject == Some(limits::TIMEOUT) => Some(Wins::Stopped),
        TREND if subject.is_none() => Some(Wins::OldTime),
        _ => None,
    }
}

/// What the suggestion of this code asks for, in a few words that stand behind the name of its
/// target. Every suggestion that was ever stored has them, also one that no analysis finds any more.
pub fn to_do(code: &str, subject: Option<&str>) -> String {
    let of_target = match code {
        LONG_POLE => "split the case that it waits for",
        LONG_TAIL => "review its slowest cases",
        CONCENTRATION => "move out its largest case group",
        IMBALANCE => "split it into targets that run side by side",
        TREND => "find what made it slower",
        VARIANCE => "find why its time varies",
        LOGS => "write less output",
        MEMORY => "review its share of the memory",
        SPLIT => "split it into smaller targets",
        SERVER => "run its database on a Debian image, which sorts text in another order",
        SETUP => "cut the setup of its tests",
        LIMITS if subject == Some(limits::BUDGET) => {
            return "lower the time limit of its cases".into();
        }
        LIMITS => return "lower its time limit".into(),
        NEVER_RED => "run it less often, because it was never red",
        // Another version of fastgate stored it.
        _ => return format!("{code}, which this fastgate does not know"),
    };
    let of_case = match code {
        TREND => "find what made one case slower",
        VARIANCE => "find why the time of one case varies",
        LOGS => "write less output in one case",
        _ => of_target,
    };
    match subject {
        Some(subject) => format!("{of_case}, {}", printable(subject)),
        None => of_target.to_owned(),
    }
}

/// What one run wins at most.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Most {
    pub of_a_run: Duration,
    /// Only a run wins it whose target did not pass and took at least this long.
    pub stopped_at: Option<Duration>,
}

impl From<Duration> for Most {
    fn from(of_a_run: Duration) -> Self {
        Self {
            of_a_run,
            stopped_at: None,
        }
    }
}

/// What one run wins at most by a suggestion of the kind [`Wins::AtMost`] or [`Wins::Stopped`], as
/// its evidence says. By the split of one test, how long that ran after all others, or where nobody
/// saw that, how much longer it took than its target needs for the other tests.
pub fn most_wins(found: &Insight) -> Option<Most> {
    let of = |name| found.evidence.get(name).copied();
    let most = match found.code.as_str() {
        LONG_POLE => match of(last::ALONE) {
            Some(alone) => alone,
            None => of(shape::MEDIAN)?.saturating_sub(of(shape::PEER_FLOOR)?),
        },
        SERVER => of(database::MOST)?,
        SETUP => of(setup::MOST)?,
        LIMITS => {
            let limit = of(limits::LIMIT)?;
            return Some(Most {
                of_a_run: Duration::from_millis(limit.saturating_sub(of(limits::PROPOSED)?)),
                stopped_at: Some(Duration::from_millis(limit)),
            });
        }
        _ => return None,
    };
    Some(Duration::from_millis(most).into())
}

/// Identifies the kind of measured unit, even when two rungs use the same name.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnitKind {
    Test,
    Lint,
    Typecheck,
    Gate,
}

/// Evidence for a suggested next step. Nothing in this document authorizes a pass.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Insight {
    pub code: String,
    pub target: String,
    pub kind: UnitKind,
    pub subject: Option<String>,
    /// Units are part of each evidence key. A ratio of one is 10,000 basis points.
    pub evidence: BTreeMap<String, u64>,
    pub message: String,
    /// One existing inspection command as an argument vector.
    pub next: Vec<String>,
    /// Severity in the detector's own units, comparable for the same code and subject.
    pub strength: u64,
}

#[derive(Default)]
pub(crate) struct Input {
    pub targets: Vec<Target>,
    pub gates: Vec<Gate>,
}

pub(crate) struct Target {
    pub name: String,
    pub kind: UnitKind,
    /// Comparable measured wall times, newest first.
    pub wall_ms: Vec<u64>,
    /// The same runs without what they waited for others.
    pub own: Own,
    /// Measured execution width for the same cohort as the case data.
    pub width: Option<u32>,
    pub cases: Vec<Case>,
    /// How many of the runs, the newest first, `cases` has the times of.
    pub case_runs: usize,
    pub log_bytes: Vec<u64>,
    pub memory: Option<MemorySample>,
    /// What gives each of its cases a database.
    pub database: Option<Database>,
    /// The runs whose times are in `wall_ms`, in the same order.
    pub runs: Vec<Ran>,
    /// One of its newest runs was red, a filtered one with them.
    pub red: bool,
    /// Its last weeks.
    pub record: Option<Record>,
    /// What the project's config says of it now.
    pub settings: Option<TargetSettings>,
}

/// One full run of a target.
pub(crate) struct Ran {
    pub started_ms: i64,
    pub tests: TestTimes,
}

/// How long a target took for itself in each of its runs, newest first.
#[derive(Clone, Default)]
pub(crate) struct Own {
    /// No longer than this: a wait that the run recorded is taken off.
    pub most_ms: Vec<u64>,
    /// No less than this. It ends before the first run that does not say what it waited, whose
    /// whole time can have been a wait.
    pub least_ms: Vec<u64>,
}

impl Own {
    pub(crate) fn of(runs: impl Iterator<Item = (u64, Waits)>) -> Self {
        let mut own = Self::default();
        let mut known = true;
        for (wall_ms, waits) in runs {
            let ms = |wait: Duration| u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
            let most = wall_ms.saturating_sub(waits.others.map_or(0, ms));
            own.most_ms.push(most);
            known &= waits.others.is_some();
            if known {
                // Other cases can have run while one waited for the broker, so it takes off at most
                // the whole wait.
                let broker = waits.broker.map_or(0, ms);
                own.least_ms.push(most.saturating_sub(broker));
            }
        }
        own
    }

    /// Times that hold no wait for others.
    pub(crate) fn exact(ms: &[u64]) -> Self {
        Self {
            most_ms: ms.to_vec(),
            least_ms: ms.to_vec(),
        }
    }
}

pub(crate) struct Case {
    pub name: String,
    /// Rust binary ID, when the runner identifies the case as Rust.
    pub program: Option<String>,
    pub timings_ms: Vec<u64>,
    pub log_bytes: Vec<u64>,
}

pub(crate) struct Gate {
    pub wall_ms: u64,
    /// Named units measured in this exact gate, with their wall time in milliseconds.
    pub targets: Vec<(String, u64)>,
}

pub(crate) fn detect(input: &Input) -> Vec<Insight> {
    let mut found = Vec::new();
    for target in &input.targets {
        shape::detect(target, &mut found);
        signals::detect(target, &mut found);
        found.extend(split::detect(target));
        found.extend(database::detect(target));
        found.extend(setup::detect(target));
        found.extend(limits::detect(target));
        found.extend(never_red::detect(target));
    }
    found.extend(shape::imbalance(&input.gates));
    split::fold(&mut found);
    found.sort_by(|a, b| a.identity().cmp(&b.identity()));
    found
}

impl Insight {
    fn new<const N: usize>(
        code: &str,
        unit: (&str, UnitKind),
        subject: Option<&str>,
        evidence: [(&str, u64); N],
        strength: u64,
        message: String,
    ) -> Self {
        let (target, kind) = unit;
        let args = match (code, kind) {
            (CONCENTRATION | IMBALANCE | SPLIT, _) => vec!["fastgate", "plan", "--json"],
            (LONG_POLE | LONG_TAIL | TREND | VARIANCE | SETUP, UnitKind::Test) => {
                vec!["fastgate", "times", "--slowest", "20", "--", target]
            }
            (LIMITS, _) => {
                let setting = limits::key(subject.unwrap_or(limits::TIMEOUT));
                vec!["fastgate", "config", "explain", "--", target, setting]
            }
            (NEVER_RED, _) => vec!["fastgate", "analyze", "--since", "30d", "--target", target],
            (SERVER, _) => vec!["fastgate", "db", "status"],
            _ => vec!["fastgate", "status", "--machine", "--json"],
        };
        Self {
            code: code.into(),
            target: target.into(),
            kind,
            subject: subject.map(str::to_owned),
            evidence: evidence.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            message,
            next: args.into_iter().map(str::to_owned).collect(),
            strength,
        }
    }

    fn identity(&self) -> (&str, UnitKind, &str, Option<&str>) {
        (&self.code, self.kind, &self.target, self.subject.as_deref())
    }
}

impl Target {
    fn unit(&self) -> (&str, UnitKind) {
        (&self.name, self.kind)
    }

    /// Its newest full runs.
    fn latest(&self) -> std::slice::Iter<'_, Ran> {
        self.runs[..self.runs.len().min(HISTORY_SAMPLES)].iter()
    }
}

/// How much was seen, such as `12 full runs over 3 days`.
fn over<'a>(runs: impl Iterator<Item = &'a Ran> + Clone) -> String {
    let n = runs.clone().count();
    let starts = runs.map(|run| run.started_ms);
    let (first, last) = (starts.clone().min(), starts.max());
    let span = first.zip(last).map_or(0, |(first, last)| last - first);
    const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
    match (span + DAY_MS - 1) / DAY_MS {
        ..=1 => format!("{n} full runs within a day"),
        days => format!("{n} full runs over {days} days"),
    }
}

/// Most recent samples limit the influence of obsolete suite versions.
const HISTORY_SAMPLES: usize = 12;

fn latest(history: &[u64]) -> &[u64] {
    &history[..history.len().min(HISTORY_SAMPLES)]
}

fn median(history: &[u64]) -> Option<u64> {
    let rank = history.len().checked_sub(1)? / 2;
    Some(*history.to_vec().select_nth_unstable(rank).1)
}

fn basis_points(part: u64, whole: u64) -> Option<u64> {
    let ratio = (u128::from(part) * 10_000).checked_div(u128::from(whole))?;
    Some(u64::try_from(ratio).unwrap_or(u64::MAX))
}

/// This share of a time.
fn basis_points_of(share: u64, ms: u64) -> u64 {
    let part = u128::from(ms) * u128::from(share) / 10_000;
    u64::try_from(part).unwrap_or(u64::MAX)
}

fn whole_ms(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

fn sum(values: impl Iterator<Item = u64>) -> u64 {
    values.fold(0, u64::saturating_add)
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

fn seconds(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1_000.0)
}

fn percent(bp: u64) -> String {
    format!("{:.0}%", bp as f64 / 100.0)
}

fn printable(label: &str) -> String {
    label
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}
