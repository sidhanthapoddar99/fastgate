//! Pure suggestions from measured project histories. These numbers never affect a verdict.

mod shape;
mod signals;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    /// Measured execution width for the same cohort as the case data.
    pub width: Option<u32>,
    pub cases: Vec<Case>,
    pub log_bytes: Vec<u64>,
    pub memory: Option<Memory>,
}

pub(crate) struct Case {
    pub name: String,
    pub group: Option<String>,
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

pub(crate) struct Memory {
    pub peak_bytes: u64,
    pub grant_bytes: u64,
    pub tmpdir_peak_bytes: Option<u64>,
    pub tmpdir_limit_bytes: Option<u64>,
    pub scratch_peak_bytes: Option<u64>,
    pub scratch_limit_bytes: Option<u64>,
    pub shmem_peak_bytes: Option<u64>,
}

pub(crate) fn detect(input: &Input) -> Vec<Insight> {
    let mut found = Vec::new();
    for target in &input.targets {
        shape::detect(target, &mut found);
        signals::detect(target, &mut found);
    }
    found.extend(shape::imbalance(&input.gates));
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
            (CONCENTRATION | IMBALANCE, _) => vec!["fastgate", "plan", "--json"],
            (LONG_POLE | LONG_TAIL | TREND | VARIANCE, UnitKind::Test) => {
                vec!["fastgate", "times", "--slowest", "20", "--", target]
            }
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
