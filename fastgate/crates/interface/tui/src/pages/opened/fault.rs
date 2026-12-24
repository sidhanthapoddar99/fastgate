//! What broke in a run: how many tests, which targets failed without one, and the first failure.

use crate::fmt;
use crate::model::runs::cases_of;
use fastgate_diag::blocked::{Blocked, Step};
use fastgate_status::outcome;
use fastgate_status::{CommandFailure, CommandRun, TargetCost};

/// The failure that a person reads first: that of the first target that failed, by start.
pub(crate) fn first_failure(run: &CommandRun) -> Option<&CommandFailure> {
    let cost = |f: &CommandFailure| run.targets.iter().find(|t| t.target == f.target);
    let own = |f: &&CommandFailure| cost(f).is_none_or(|t| t.status != outcome::PASSED);
    let start = |f: &&CommandFailure| {
        let at = cost(f).and_then(|t| t.start_ms);
        (at.is_none(), at)
    };
    // The first of equals, so the order within a target stays the run's own.
    run.failures.iter().filter(own).min_by_key(start)
}

/// The causes of the failures without a test, each in one text.
fn causes(run: &CommandRun) -> Vec<String> {
    let whole = run.failures.iter().filter(|f| f.case_id.is_none());
    whole.map(|f| f.cause.join("\n")).collect()
}

/// A step that failed, by its name, and the targets that did not run for it.
pub(crate) struct Script {
    pub(crate) name: String,
    pub(crate) targets: Vec<String>,
    /// Whether its failure says more than that it failed.
    pub(crate) has_reason: bool,
}

/// The step that kept the target of this failure from running. `None` for a failure of its own.
pub(crate) fn script(run: &CommandRun, failure: &CommandFailure) -> Option<Script> {
    let own = failure.cause.join("\n");
    let by = Blocked::read(&own)
        .filter(|_| failure.case_id.is_none())?
        .by;
    let causes = causes(run);
    let steps = Step::all(causes.iter().map(String::as_str));
    let step = steps.into_iter().find(|step| step.by.step == by.step)?;
    Some(Script {
        name: step.by.step.to_owned(),
        has_reason: by.why.is_some(),
        targets: step.targets.into_iter().map(str::to_owned).collect(),
    })
}

/// How many tests failed, and of how many. The second is `None` when a target did not count its
/// tests, because a smaller whole would be wrong.
pub(crate) fn tests_failed(run: &CommandRun) -> (u64, Option<u64>) {
    let (mut failed, mut all, mut counted) = (0, 0, true);
    let met = |name: &str| -> u64 {
        let of = run.failures.iter().filter(|f| f.target == name);
        of.filter(|f| f.case_id.is_some())
            .map(|f| 1 + u64::from(f.same_cause))
            .sum()
    };
    for t in &run.targets {
        match &t.cases {
            Some(c) => {
                failed += u64::from(c.failed);
                all += cases_of(c);
            }
            None => {
                failed += met(&t.target);
                counted &= t.kind != "test";
            }
        }
    }
    (failed, counted.then_some(all))
}

/// Whether the words of a failure are those of a compiler.
fn not_compiled(failure: &CommandFailure) -> bool {
    failure.cause.iter().any(|line| {
        ["error[E", "error TS"].iter().any(|s| line.starts_with(s)) || line.contains("not compile")
    })
}

/// How a target ended that failed without a failing test, by its failure alone.
pub(super) fn ended(failure: &CommandFailure) -> &'static str {
    match failure.status.as_str() {
        _ if not_compiled(failure) => "did not compile",
        outcome::NOT_RUN => "could not run",
        _ => "failed",
    }
}

/// The step of a target that failed without a failing test. `None` when the run did not say.
pub(crate) fn step(run: &CommandRun, failure: &CommandFailure) -> Option<&'static str> {
    let cost = run.targets.iter().find(|t| t.target == failure.target)?;
    match (cost.kind.as_str(), ended(failure)) {
        (_, "could not run") => None,
        ("lint", _) => Some("lint"),
        ("typecheck", _) => Some("type check"),
        ("check", _) => Some("check"),
        (_, "did not compile") => Some("build"),
        _ => cost.cases.is_none().then_some("before its first test"),
    }
}

/// The same, with what the run knows of the target.
fn whole_target(run: &CommandRun, failure: &CommandFailure) -> &'static str {
    let cost = run.targets.iter().find(|t| t.target == failure.target);
    let untested = |t: &TargetCost| t.kind == "test" && t.cases.is_none();
    match ended(failure) {
        // A check that finds an error in the code is no build.
        "did not compile" if cost.is_some_and(|t| t.kind == "lint") => "failed",
        "failed" if cost.is_some_and(untested) => "failed before any test ran",
        word => word,
    }
}

/// What broke, in a few words: `3 of 1,395 tests failed, and lint failed`. `None` for a run that
/// passed.
pub(crate) fn broke(run: &CommandRun) -> Option<String> {
    if run.result == outcome::PASSED
        || run.failures.is_empty() && run.result == outcome::INTERRUPTED
    {
        return None;
    }
    let mut said = Vec::new();
    let (failed, all) = tests_failed(run);
    match all {
        _ if failed == 0 => {}
        Some(all) => said.push(format!(
            "{} of {} failed",
            fmt::number(failed),
            fmt::count(all, "test", "tests")
        )),
        None => said.push(format!("{} failed", fmt::count(failed, "test", "tests"))),
    }
    // What a step kept from running has no fault of its own, so the step is said for all of them.
    let causes = causes(run);
    let steps = Step::all(causes.iter().map(String::as_str));
    match steps.as_slice() {
        [] => {}
        [one] => said.push(one.said()),
        [first, more @ ..] => said.push(format!(
            "{}, and {} failed too",
            first.said(),
            fmt::count(more.len() as u64, "other script", "other scripts")
        )),
    }
    let whole: Vec<&CommandFailure> = run
        .failures
        .iter()
        .filter(|f| {
            f.case_id.is_none() && !steps.iter().any(|step| step.targets.contains(&&*f.target))
        })
        .collect();
    match whole.as_slice() {
        [] => {}
        [one] => said.push(format!("{} {}", one.target, whole_target(run, one))),
        [first, more @ ..] => said.push(format!(
            "{} {} and {} failed too",
            first.target,
            whole_target(run, first),
            fmt::count(more.len() as u64, "other", "others")
        )),
    }
    match run.result.as_str() {
        outcome::INTERRUPTED => said.push("it was stopped".into()),
        _ if !said.is_empty() => {}
        outcome::NOT_RUN => said.push("it could not run".into()),
        _ => said.push("it failed".into()),
    }
    Some(said.join(", and "))
}
