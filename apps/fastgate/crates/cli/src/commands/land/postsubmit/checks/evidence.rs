use super::{CheckResult, FailureId, Suite, fault};
use fastgate_diag::Result;
use fastgate_queue::landing::PostsubmitVerdict;
use fastgate_run::{CaseId, Reported, contract::Filter, junit, nextest::args};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

mod files;
pub(super) use files::oracle;
use files::{json, text};

const AGGREGATE_SUITES: [(&str, &str); 3] = [
    ("workspace-docs", "workspace doctests"),
    ("wrappers", "gate-queue wrapper fixtures"),
    ("parity-docs", "parity doctests"),
];

#[derive(Serialize)]
pub(super) struct RequestCase<'a> {
    #[serde(flatten)]
    pub id: &'a FailureId,
    pub expression: String,
}

impl<'a> RequestCase<'a> {
    pub(super) fn new(id: &'a FailureId) -> Result<Self> {
        check_id(id)?;
        let case = Filter::Case(CaseId(format!("{} {}", id.binary, id.case)));
        let expression = format!("({})", args::expression(None, Some(&case)));
        Ok(Self { id, expression })
    }
}

fn check_id(id: &FailureId) -> Result<()> {
    if id.binary.is_empty()
        || id.binary.chars().any(char::is_whitespace)
        || id.case.trim().is_empty()
        || id.case.chars().any(char::is_control)
        || id.binary.chars().any(char::is_control)
    {
        return Err(fault(
            "postsubmit evidence has an invalid binary or case ID",
        ));
    }
    Ok(())
}

pub(super) fn check_status(status: Option<i32>) -> Result<()> {
    if !matches!(status, Some(0 | 1)) {
        return Err(fault(format!(
            "postsubmit did not complete with an adjudicated exit ({status:?}); see its log"
        )));
    }
    Ok(())
}

pub(super) fn reconcile_exit(exit: Option<i32>, result: &CheckResult) -> Result<()> {
    let has_failures = !result.failures.is_empty() || !result.aggregate_failures.is_empty();
    if (exit == Some(1)) != has_failures {
        return Err(fault(
            "postsubmit exit disagrees with the case evidence; see its log",
        ));
    }
    Ok(())
}

pub(super) fn full_rust(dir: &Path) -> Result<CheckResult> {
    let mut result = complete(suites(dir, None))?;
    for (name, label) in AGGREGATE_SUITES {
        if aggregate_failed(dir, name, label)? {
            result.aggregate_failures.push(label);
        }
    }
    Ok(result.judge())
}

fn aggregate_failed(dir: &Path, name: &str, label: &str) -> Result<bool> {
    let file = dir.join(format!("{name}.exit"));
    match text(&file)?.as_deref().map(str::trim) {
        Some("0") => Ok(false),
        Some("1") => Ok(true),
        _ => Err(fault(format!(
            "the postsubmit verdict for {label} is missing or incomplete"
        ))),
    }
}

fn full_suite(dir: &Path, suite: Suite) -> Result<CheckResult> {
    let cases = read_junit(dir, suite)?;
    if cases.passed.is_empty() && cases.failures.is_empty() {
        return Err(fault(format!(
            "postsubmit suite {} ran no case",
            suite.name()
        )));
    }
    suite_exit(dir, suite, &cases)?;
    Ok(cases)
}

pub(super) fn partial_rust(dir: &Path, only: Option<&BTreeSet<FailureId>>) -> CheckResult {
    let mut result = CheckResult::empty();
    for cases in suites(dir, only).flatten() {
        result.merge(cases);
    }
    if only.is_none() {
        result
            .aggregate_failures
            .extend(AGGREGATE_SUITES.into_iter().filter_map(|(name, label)| {
                matches!(aggregate_failed(dir, name, label), Ok(true)).then_some(label)
            }));
    }
    result
}

pub(super) fn replay_rust(dir: &Path, wanted: &BTreeSet<FailureId>) -> Result<CheckResult> {
    complete(suites(dir, Some(wanted)))
}

fn complete(results: impl Iterator<Item = Result<CheckResult>>) -> Result<CheckResult> {
    let mut result = CheckResult::empty();
    for cases in results {
        result.merge(cases?);
    }
    Ok(result.judge())
}

fn suites<'a>(
    dir: &'a Path,
    only: Option<&'a BTreeSet<FailureId>>,
) -> impl Iterator<Item = Result<CheckResult>> + 'a {
    [Suite::Cli, Suite::Parity]
        .into_iter()
        .filter_map(move |suite| match only {
            None => Some(full_suite(dir, suite)),
            Some(ids) => {
                let expected: BTreeSet<_> =
                    ids.iter().filter(|id| id.suite == suite).cloned().collect();
                (!expected.is_empty()).then(|| replay_suite(dir, suite, &expected))
            }
        })
}

fn replay_suite(dir: &Path, suite: Suite, expected: &BTreeSet<FailureId>) -> Result<CheckResult> {
    let path = dir.join(format!("{}.selected.json", suite.name()));
    let listed: Vec<FailureId> = json(&path)?;
    let mut present = BTreeSet::new();
    for id in listed {
        if !expected.contains(&id) || !present.insert(id) {
            return Err(fault(
                "Nextest selection has a duplicate or unrequested replay ID",
            ));
        }
    }
    let mut cases = if present.is_empty() {
        CheckResult::empty()
    } else {
        read_junit(dir, suite)?
    };
    if !cases.passed.union(&cases.failures).eq(present.iter()) {
        return Err(fault(
            "Nextest did not report exactly the listed replay cases",
        ));
    }
    suite_exit(dir, suite, &cases)?;
    cases.absent.extend(expected.difference(&present).cloned());
    Ok(cases)
}

fn read_junit(dir: &Path, suite: Suite) -> Result<CheckResult> {
    let path = dir.join(format!("{}.xml", suite.name()));
    let xml = text(&path)?
        .ok_or_else(|| fault(format!("postsubmit report {} is missing", path.display())))?;
    let parsed = junit::parse(&xml).map_err(|why| fault(format!("{}: {why}", path.display())))?;
    let mut result = CheckResult::empty();
    let mut known = BTreeSet::new();
    for row in parsed {
        let binary = row
            .id
            .group()
            .ok_or_else(|| fault("a postsubmit case has no binary ID"))?;
        let id = FailureId {
            suite,
            binary: binary.to_owned(),
            case: row.id.name().to_owned(),
        };
        check_id(&id)?;
        if !known.insert(id.clone())
            || row.retries.unwrap_or(0) != 0
            || row.retry_count_unknown
            || !row.earlier.is_empty()
        {
            return Err(fault("a postsubmit case has duplicate or retried evidence"));
        }
        if let Some(outcome) = junit_outcome(row.reported)? {
            result.add(id, outcome)?;
        }
    }
    Ok(result)
}

fn junit_outcome(reported: Reported) -> Result<Option<CaseOutcome>> {
    match reported {
        Reported::Passed => Ok(Some(CaseOutcome::Passed)),
        Reported::Failed => Ok(Some(CaseOutcome::Failed)),
        Reported::Skipped => Ok(None),
        Reported::TimedOut => Err(fault("a postsubmit case timed out without a test verdict")),
    }
}

fn suite_exit(dir: &Path, suite: Suite, cases: &CheckResult) -> Result<()> {
    let path = dir.join(format!("{}.exit", suite.name()));
    let exit = text(&path)?.and_then(|s| s.trim().parse().ok());
    check_status(exit)?;
    reconcile_exit(exit, cases)
}

#[derive(Deserialize)]
struct FixtureCase {
    #[serde(flatten)]
    id: FailureId,
    outcome: CaseOutcome,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum CaseOutcome {
    Passed,
    Failed,
    Absent,
}

pub(super) fn fixture_report(
    path: &Path,
    wanted: Option<&BTreeSet<FailureId>>,
    exit: Option<i32>,
) -> Result<CheckResult> {
    let mut result = CheckResult::empty();
    let Some(report) = text(path)? else {
        if wanted.is_some() {
            return Err(fault("the parity replay produced no case report"));
        }
        result.verdict = if exit == Some(0) {
            PostsubmitVerdict::Passed
        } else {
            PostsubmitVerdict::Red
        };
        return Ok(result);
    };
    let cases =
        serde_json::from_str::<Vec<FixtureCase>>(&report).map_err(|why| fault(why.to_string()))?;
    for case in cases {
        if case.id.suite != Suite::Parity
            || (wanted.is_none() && matches!(case.outcome, CaseOutcome::Absent))
        {
            return Err(fault(
                "the parity fixture report contains an invalid case outcome",
            ));
        }
        result.add(case.id, case.outcome)?;
    }
    if wanted.is_some_and(|ids| *ids != result.ids()) {
        return Err(fault(
            "the parity replay report does not name exactly the requested cases",
        ));
    }
    reconcile_exit(exit, &result)?;
    Ok(result.judge())
}

impl CheckResult {
    fn empty() -> Self {
        Self {
            verdict: PostsubmitVerdict::CouldNotRun,
            failures: BTreeSet::new(),
            passed: BTreeSet::new(),
            absent: BTreeSet::new(),
            aggregate_failures: Vec::new(),
        }
    }

    fn add(&mut self, id: FailureId, outcome: CaseOutcome) -> Result<()> {
        check_id(&id)?;
        if self.failures.contains(&id) || self.passed.contains(&id) || self.absent.contains(&id) {
            return Err(fault(format!(
                "postsubmit evidence repeats {} {}",
                id.binary, id.case
            )));
        }
        match outcome {
            CaseOutcome::Passed => self.passed.insert(id),
            CaseOutcome::Failed => self.failures.insert(id),
            CaseOutcome::Absent => self.absent.insert(id),
        };
        Ok(())
    }

    fn merge(&mut self, other: Self) {
        self.passed.extend(other.passed);
        self.failures.extend(other.failures);
        self.absent.extend(other.absent);
    }

    fn ids(&self) -> BTreeSet<FailureId> {
        self.passed
            .iter()
            .chain(&self.failures)
            .chain(&self.absent)
            .cloned()
            .collect()
    }

    fn judge(mut self) -> Self {
        self.verdict = if !self.failures.is_empty() || !self.aggregate_failures.is_empty() {
            PostsubmitVerdict::Red
        } else if self.absent.is_empty() && !self.passed.is_empty() {
            PostsubmitVerdict::Passed
        } else {
            PostsubmitVerdict::CouldNotRun
        };
        self
    }
}

#[cfg(test)]
mod tests;
