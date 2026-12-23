//! What failed in a run, each cause once, and whether an earlier run had met it.

use crate::summary::RunRow;
use fastgate_analytics::commands::{Command, Failed, cause_key};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Failure {
    /// Empty for what failed before any target.
    pub target: String,
    /// The first case that met the cause. `None` when no case did.
    pub case: Option<String>,
    /// How many cases met it, that one included.
    pub cases: u64,
    /// `failed`, or `not_run` when nothing could be judged.
    pub status: String,
    /// `file:line:column`.
    pub location: Option<String>,
    pub cause: Vec<String>,
    /// The command that runs it again.
    pub rerun: Option<String>,
    /// How many earlier kept runs of the project met it, and the first and the last of them.
    /// `None` when its cause is not known, as in an export from before 0.7.1.
    pub earlier_runs: Option<usize>,
    pub first: Option<RunRow>,
    pub last: Option<RunRow>,
}

pub(super) fn all(run: &Command, earlier: &[&Command]) -> Vec<Failure> {
    let mut seen: Vec<Option<String>> = Vec::new();
    let mut failures: Vec<Failure> = Vec::new();
    for failed in &run.failures {
        let key = known_key(failed, run);
        let cases = 1 + u64::from(failed.same_cause);
        // Two unknown causes can be two.
        let same = |other: &Option<String>| key.is_some() && *other == key;
        match seen.iter().position(same) {
            Some(at) => failures[at].cases += cases,
            None => {
                let met = key.as_deref().map(|key| met(failed, key, earlier));
                failures.push(told(failed, cases, met.as_deref()));
                seen.push(key);
            }
        }
    }
    failures
}

/// What is equal for equal causes. `None` when the failure says nothing of its cause.
pub(crate) fn known_key(failed: &Failed, run: &Command) -> Option<String> {
    is_known(failed).then(|| cause_key(&failed.cause, &run.worktree))
}

/// Whether the failure says anything of its cause.
fn is_known(failed: &Failed) -> bool {
    failed.cause.location.is_some() || failed.cause.lines.iter().any(|line| !line.is_empty())
}

/// The runs that met the cause with this key.
fn met<'a>(failed: &Failed, key: &str, earlier: &[&'a Command]) -> Vec<&'a Command> {
    let same = |run: &Command, other: &Failed| {
        // The key is a hash, so the target is asked first.
        other.cause.target == failed.cause.target && cause_key(&other.cause, &run.worktree) == key
    };
    let met = |run: &&&Command| run.failures.iter().any(|other| same(run, other));
    earlier.iter().filter(met).copied().collect()
}

fn told(failed: &Failed, cases: u64, met: Option<&[&Command]>) -> Failure {
    let row = |run: Option<&&Command>| run.map(|run| RunRow::of(run));
    Failure {
        target: failed.cause.target.clone(),
        case: Some(failed.case_id.clone()).filter(|case| !case.is_empty()),
        cases,
        status: failed.status.clone(),
        location: failed.cause.location.clone(),
        cause: failed.cause.lines.clone(),
        rerun: failed.rerun.clone(),
        earlier_runs: met.map(<[_]>::len),
        first: row(met.and_then(<[_]>::first)),
        last: row(met.and_then(<[_]>::last)),
    }
}
