//! One run: what to call it, how to do it again, and what it usually takes.

use crate::copy::quote;
use crate::cx::Cx;
use crate::model::speed::middle;
use crate::model::sum::Sum;
use crate::model::time::DAY_MS;
use crate::model::totals::Window;
use crate::theme::Role;
use fastgate_status::outcome;
use fastgate_status::{CaseCounts, CommandDay, CommandRun, Part, TargetCost};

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

/// What a run did, equal for runs that did the same.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Work<'a> {
    /// Its project, command and filter.
    asked: (&'a str, &'a str, Option<&'a str>),
    /// What ran and what was reused, in one order.
    ran: Vec<(&'a str, &'a str)>,
    /// Its arguments, of a run that kept no target.
    args: Option<&'a [String]>,
}

fn work(r: &CommandRun) -> Work<'_> {
    let reused = r.reused.iter().map(|t| ("reused", t.target.as_str()));
    let targets = r.targets.iter();
    let mut names: Vec<(&str, &str)> = targets
        .map(|t| (t.kind.as_str(), t.target.as_str()))
        .chain(reused)
        .collect();
    names.sort_unstable();
    Work {
        asked: (&r.project, &r.command, r.filter.as_deref()),
        args: r.args.as_deref().filter(|_| names.is_empty()),
        ran: names,
    }
}

/// The places of the runs, those that did the same work side by side.
fn by_work(runs: &[CommandRun]) -> Vec<usize> {
    let mut places: Vec<usize> = (0..runs.len()).collect();
    places.sort_by_cached_key(|at| work(&runs[*at]));
    places
}

/// The listed runs that did the same work, without this one: the same project, command, filter
/// and targets, and the same ones reused. A run that kept no target is like those that were
/// asked the same.
pub(crate) fn runs_like<'a>(r: &CommandRun, cx: &Cx<'a>) -> Vec<&'a CommandRun> {
    let runs = cx.runs();
    let places = cx.facts.by_work.get_or_init(|| by_work(runs));
    let same = work(r);
    let from = places.partition_point(|at| work(&runs[*at]) < same);
    let like = &places[from..];
    let like = &like[..like.partition_point(|at| work(&runs[*at]) == same)];
    let like = like.iter().map(|at| &runs[*at]);
    like.filter(|o| o.id != r.id).collect()
}

/// Every case a target counted, whatever became of it.
pub(crate) fn cases_of(c: &CaseCounts) -> u64 {
    let all = [c.passed, c.failed, c.skipped, c.not_run];
    all.map(u64::from).iter().sum()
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
pub(crate) fn run_usual(r: &CommandRun, cx: &Cx<'_>) -> Option<u64> {
    let like: Vec<u64> = runs_like(r, cx)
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

/// Sign, word and colour of `result`, or of the `status` of a target or a failure: the one table for
/// every page and for the summary of a run.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Stage, story};

    /// The runs like `r`, found by looking at every run.
    fn walked<'a>(r: &CommandRun, runs: &'a [CommandRun]) -> Vec<&'a str> {
        let did = |r: &CommandRun| {
            let ran = r.targets.iter().map(|t| format!("{} {}", t.kind, t.target));
            let reused = r.reused.iter().map(|t| format!("reused {}", t.target));
            let mut did: Vec<String> = ran.chain(reused).collect();
            did.sort();
            did
        };
        let like = runs.iter().filter(|o| {
            o.id != r.id
                && (&o.project, &o.command, &o.filter) == (&r.project, &r.command, &r.filter)
                && did(o) == did(r)
                && (!did(r).is_empty() || o.args == r.args)
        });
        like.map(|o| o.id.as_str()).collect()
    }

    #[test]
    fn the_runs_like_one_are_those_a_look_at_every_run_finds() {
        let mut doc = story();
        let Some(Part::Read(c)) = &mut doc.commands else {
            panic!("the story has runs");
        };
        // Each run stands beside four others: its equal, one with a filter, and two that kept no
        // target, of which one was asked something else.
        for run in c.runs.clone() {
            let changes: [fn(&mut CommandRun); 4] = [
                |r| r.targets.reverse(),
                |r| r.filter = Some("one".into()),
                |r| (r.targets, r.reused) = (Vec::new(), Vec::new()),
                |r| {
                    (r.targets, r.reused) = (Vec::new(), Vec::new());
                    r.args = Some(vec!["other".into()]);
                },
            ];
            for (n, change) in changes.iter().enumerate() {
                let mut other = run.clone();
                other.id = format!("{}-{n}", run.id);
                change(&mut other);
                c.runs.push(other);
            }
        }
        let mut stage = Stage::new(doc);
        let cx = stage.app().cx().expect("a document");
        let mut most = 0;
        for run in cx.runs() {
            let like = runs_like(run, &cx);
            let like: Vec<&str> = like.iter().map(|r| r.id.as_str()).collect();
            assert_eq!(like, walked(run, cx.runs()), "{}", run.id);
            most = most.max(like.len());
        }
        assert!(most > 1, "some runs are like others");
    }
}
