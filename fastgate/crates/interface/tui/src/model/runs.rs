//! One run: what to call it, how to do it again, and what it usually takes.

use crate::copy::quote;
use crate::cx::Cx;
use crate::model::speed::middle;
use crate::model::sum::Sum;
use crate::model::time::DAY_MS;
use crate::theme::Role;
use fastgate_status::{CommandRun, Commands, Part, TargetCost};

/// What stands in an argument whose value was hidden.
const HIDDEN: &str = "[redacted]";

/// Its test targets, the ones that ran before the ones that were reused.
fn tests(r: &CommandRun) -> Vec<&str> {
    let ran = r.targets.iter().filter(|t| t.kind == "test");
    ran.map(|t| t.target.as_str())
        .chain(r.reused.iter().map(|t| t.target.as_str()))
        .collect()
}

/// `gate`, the only target, `api and 2 more` when they were asked for by name, or `3 targets`.
pub(crate) fn run_name(r: &CommandRun) -> String {
    let args = r.args.as_deref().unwrap_or_default();
    let tests = tests(r);
    match tests.as_slice() {
        _ if r.command != "run" => r.command.clone(),
        // Stopped or refused before any target started.
        [] => match args {
            [one] if !one.starts_with('-') => one.clone(),
            _ => r.command.clone(),
        },
        [one] => (*one).to_owned(),
        all => match args.iter().find(|a| all.contains(&a.as_str())) {
            Some(first) => format!("{first} and {} more", all.len() - 1),
            None => format!("{} targets", all.len()),
        },
    }
}

/// The command that does it again, or why there is none. Another command than the one that ran
/// is worse than none, so it is never guessed.
pub(crate) fn run_rerun(r: &CommandRun) -> Result<String, String> {
    if let Some(args) = &r.args {
        if args.iter().any(|a| a.contains(HIDDEN)) {
            return Err("One of its arguments is hidden, because it may be a secret.".into());
        }
        let words = args.iter().map(|a| quote(a));
        let words: Vec<String> = ["fastgate".to_owned(), r.command.clone()]
            .into_iter()
            .chain(words)
            .collect();
        return Ok(words.join(" "));
    }
    if r.command == "gate" {
        return Ok("fastgate gate".into());
    }
    if r.filter.is_some() {
        return Err("It ran only some tests, and how it was asked is not kept.".into());
    }
    let targets: Vec<String> = tests(r).into_iter().map(quote).collect();
    if targets.is_empty() || r.command != "run" {
        return Err("This run did not keep its command.".into());
    }
    Ok(format!("fastgate run {}", targets.join(" ")))
}

pub(crate) fn run_written(r: &CommandRun) -> Sum {
    let mut sum = Sum::default();
    for t in &r.targets {
        sum.add_all(t.writes.read().map(|w| w.bytes), 1);
    }
    sum
}

/// Reused, and of how many test targets. `None` when it had none.
pub(crate) fn run_reused(r: &CommandRun) -> Option<(usize, usize)> {
    let all = tests(r).len();
    (all > 0).then_some((r.reused.len(), all))
}

/// Stopping itself takes a few milliseconds. A run that was stopped in line has them after its
/// wait, and nobody would call that work.
const BARELY: u64 = 100;

/// What is kept of a run that was stopped before it could say what it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Silent {
    /// It was stopped in line, or while it got ready.
    BeforeWork,
    /// It had worked this long.
    After(u64),
    /// How much of its time was work is not known.
    Unknown,
}

/// `None` for every run that told what it did.
pub(crate) fn silent(r: &CommandRun) -> Option<Silent> {
    // A target that never started says nothing of the others either.
    let told = |t: &TargetCost| match t.status.as_str() {
        "interrupted" => t.cases.is_some() || t.phases.read().is_some(),
        "not_run" => t.wall_ms > 0,
        _ => true,
    };
    let told = r.targets.iter().any(told) || !(r.reused.is_empty() && r.failures.is_empty());
    if r.result != "interrupted" || told {
        return None;
    }
    let worked = r.targets.iter().map(|t| t.wall_ms).max();
    match &r.parts {
        Part::Read(p) if p.built_ms + p.tested_ms > 0 => None,
        // All that came after the start was kept as finishing up.
        Part::Read(p) if p.finished_ms < BARELY => Some(Silent::BeforeWork),
        Part::Read(p) => Some(Silent::After(p.finished_ms)),
        _ => Some(match worked {
            None => Silent::Unknown,
            Some(0..BARELY) => Silent::BeforeWork,
            Some(ms) => Silent::After(ms),
        }),
    }
}

/// What ran and what was reused, in one order for equal runs.
fn ran(r: &CommandRun) -> Vec<(&str, &str)> {
    let reused = r.reused.iter().map(|t| ("reused", t.target.as_str()));
    let targets = r.targets.iter();
    let mut names: Vec<(&str, &str)> = targets
        .map(|t| (t.kind.as_str(), t.target.as_str()))
        .chain(reused)
        .collect();
    names.sort_unstable();
    names
}

/// Runs that did the same work, without this one: the same project, command, filter and targets,
/// and the same ones reused. A run that kept no target is like those that were asked the same.
pub(crate) fn runs_like<'a>(r: &CommandRun, runs: &'a [CommandRun]) -> Vec<&'a CommandRun> {
    let same = ran(r);
    let like = |o: &&CommandRun| {
        o.id != r.id
            && o.project == r.project
            && o.command == r.command
            && o.filter == r.filter
            && ran(o) == same
            && (!same.is_empty() || o.args == r.args)
    };
    runs.iter().filter(like).collect()
}

/// How long it stood in line. `None`: not known.
pub(crate) fn run_waited(r: &CommandRun) -> Option<u64> {
    r.parts.read().map(|parts| parts.waited_ms)
}

/// How long it took without its wait in line, which says how busy the computer was and nothing
/// of the run. `None`: not known.
pub(crate) fn run_worked(r: &CommandRun) -> Option<u64> {
    Some(r.whole_ms?.saturating_sub(run_waited(r)?))
}

/// The middle of at least 3 runs like it that passed, each without its wait in line.
pub(crate) fn run_usual(r: &CommandRun, runs: &[CommandRun]) -> Option<u64> {
    let like: Vec<u64> = runs_like(r, runs)
        .into_iter()
        .filter(|r| r.result == "passed")
        .filter_map(run_worked)
        .collect();
    middle(&like)
}

/// When it ended, or when it began while its whole time is not known.
pub(crate) fn run_ended(r: &CommandRun) -> i64 {
    let whole = r.whole_ms.and_then(|ms| i64::try_from(ms).ok());
    r.started_ms.saturating_add(whole.unwrap_or(0))
}

/// By the day it ended, as the totals of the days count. Without the local time, by how long ago
/// that was.
pub(crate) fn run_in_range(cx: &Cx<'_>, run: &CommandRun) -> bool {
    let window = cx.scope.range.window();
    let ended = run_ended(run);
    let time = &cx.facts.time;
    match (time.age(time.at_ms), time.age(ended)) {
        (Some(_), Some(age)) => window.holds(age),
        // It ends after today, because a clock was ahead.
        (Some(_), None) => true,
        (None, _) => time.at_ms.saturating_sub(ended) < (i64::from(window.to) + 1) * DAY_MS,
    }
}

/// How many listed runs of the range are in no number, because an older fastgate kept them.
pub(crate) fn runs_uncounted(cx: &Cx<'_>, c: &Commands) -> u64 {
    let old = |r: &&CommandRun| c.oldest_ms.is_none_or(|oldest| r.started_ms < oldest);
    let shown = c.runs.iter().filter(|r| cx.shows(&r.project));
    shown.filter(old).filter(|r| run_in_range(cx, r)).count() as u64
}

/// Sign, word and colour of `result` or of a target's `status`.
pub(crate) fn outcome(word: &str) -> (&'static str, &'static str, Role) {
    match word {
        "passed" => ("✓", "passed", Role::Ok),
        "failed" => ("✗", "failed", Role::Bad),
        "not_run" => ("!", "not run", Role::Warn),
        "no_tests" => ("!", "no tests", Role::Warn),
        "interrupted" => ("–", "stopped", Role::Dim),
        _ => ("?", crate::fmt::UNKNOWN, Role::Dim),
    }
}
