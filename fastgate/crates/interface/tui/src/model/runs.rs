//! One run: what to call it, how to do it again, and what it usually takes.

use crate::copy::quote;
use crate::cx::Cx;
use crate::model::speed::middle;
use crate::model::sum::Sum;
use crate::model::time::DAY_MS;
use crate::model::totals::Window;
use crate::theme::Role;
use fastgate_status::outcome;
use fastgate_status::{CommandDay, CommandRun, Part, TargetCost};

/// What stands in an argument whose value was hidden.
const HIDDEN: &str = "[redacted]";

/// Its test targets, the ones that ran before the ones that were reused.
fn tests(r: &CommandRun) -> Vec<&str> {
    let ran = r.targets.iter().filter(|t| t.kind == "test");
    ran.map(|t| t.target.as_str())
        .chain(r.reused.iter().map(|t| t.target.as_str()))
        .collect()
}

/// `gate`, the only target, or `3 targets`: a detail names them.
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
        all => format!("{} targets", all.len()),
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

/// The flag that kept the run from any earlier pass, as its record has it. `None` when it reused
/// one, or when the record names no such flag.
pub(crate) fn reuses_none(r: &CommandRun) -> Option<&'static str> {
    const FLAGS: [&str; 3] = ["--filter", "--case", "--no-cache"];
    let own = r.args.iter().flatten().map(String::as_str);
    // What stands after `--` is no flag of fastgate's.
    let own = own.take_while(|arg| *arg != "--");
    // A run without its arguments may still have kept how it was narrowed.
    let kept = r.filter.iter().flat_map(|kept| kept.split_whitespace());
    let kept = kept.filter(|_| r.args.is_none());
    let given: Vec<&str> = own.chain(kept).collect();
    let gives = |flag: &&str| {
        let flag = *flag;
        given.iter().any(|arg| arg.split('=').next() == Some(flag))
    };
    FLAGS
        .into_iter()
        .find(gives)
        .filter(|_| r.reused.is_empty())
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
        outcome::INTERRUPTED => t.cases.is_some() || t.phases.read().is_some(),
        outcome::NOT_RUN => t.wall_ms > 0,
        _ => true,
    };
    let told = r.targets.iter().any(told) || !(r.reused.is_empty() && r.failures.is_empty());
    if r.result != outcome::INTERRUPTED || told {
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
    Some(r.whole_ms.saturating_sub(run_waited(r)?))
}

/// The middle of at least 3 runs like it that passed, each without its wait in line.
pub(crate) fn run_usual(r: &CommandRun, runs: &[CommandRun]) -> Option<u64> {
    let like: Vec<u64> = runs_like(r, runs)
        .into_iter()
        .filter(|r| r.result == outcome::PASSED)
        .filter_map(run_worked)
        .collect();
    middle(&like)
}

/// When it ended.
pub(crate) fn run_ended(r: &CommandRun) -> i64 {
    let whole = i64::try_from(r.whole_ms).unwrap_or(i64::MAX);
    r.started_ms.saturating_add(whole)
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

/// Whether the run was given `--filter` or `--case`, so it ran only some cases.
pub(crate) fn narrowed(run: &CommandRun) -> bool {
    run.filter.is_some()
}

/// The narrowed commands of the shown projects on the days of `window`, which the toggle set
/// aside, counted from the day sums, so a store that lists fewer runs than it keeps counts them
/// all. `None` when the commands could not be read or none was kept, so nothing was looked at.
pub(crate) fn narrowed_in(cx: &Cx<'_>, window: Window) -> Option<u64> {
    let c = cx.commands().ok()?;
    let counted = |d: &CommandDay| window.holds(d.age) && cx.shows(&d.project);
    let hidden = cx.facts.aside.commands(counted);
    (hidden > 0 || !c.days.is_empty()).then_some(hidden)
}

/// Sign, word and colour of `result` or of a target's `status`.
pub(crate) fn outcome(word: &str) -> (&'static str, &'static str, Role) {
    match word {
        outcome::PASSED => ("✓", "passed", Role::Ok),
        outcome::FAILED => ("✗", "failed", Role::Bad),
        outcome::NOT_RUN => ("!", "not run", Role::Warn),
        outcome::NO_TESTS => ("!", "no tests", Role::Warn),
        outcome::INTERRUPTED => ("–", "stopped", Role::Dim),
        _ => ("?", crate::fmt::UNKNOWN, Role::Dim),
    }
}
