//! One run against another one, part by part and target by target. One run on each side has no
//! spread, so the usual spread of the last kept runs like them says whether a difference is one.

use super::judge::{Side, Verdict, more_by};
use super::like::{Number, RunKey, Sample, TargetKey, is_whole_and_green};
use crate::numbers::{Cost, stages};
use crate::story::{About, Grant, LAST, about, grant};
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::outcome;
use serde::Serialize;
use std::collections::BTreeSet;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TwoRuns {
    pub before: One,
    pub after: One,
    /// Why the two are not alike. Empty when they are.
    pub unlike: Vec<Unlike>,
    pub stages: Vec<StagePair>,
    /// The whole run, without its wait in line.
    pub run: Numbers,
    /// The targets that ran in both, the largest difference in time first.
    pub targets: Vec<TargetPair>,
    /// The targets that did not run in both.
    pub only_in: Vec<OnlyIn>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct One {
    pub about: About,
    pub cost: Cost,
    pub grant: Grant,
}

/// Why two runs did not have the same work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unlike {
    Project,
    Words,
    /// Nobody knows the words of one of them.
    UnknownWords,
    /// One of them was not green, so it can have stopped early.
    Result,
    /// Other targets ran, or another pass was reused.
    Work,
}

/// One part of the time from command to verdict, in both runs. `None`: not known.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StagePair {
    pub stage: &'static str,
    pub before_ms: Option<u64>,
    pub after_ms: Option<u64>,
}

/// One number of both runs, and the usual spread of the last runs like them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Judged {
    pub before: Option<f64>,
    pub after: Option<f64>,
    /// How much more it is after than before, as a part of it.
    pub by: Option<f64>,
    pub usual: Side,
    /// `None` when the two are not alike, so a difference says nothing.
    pub verdict: Option<Verdict>,
    /// As in [`super::Change`].
    pub can_be_waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Numbers {
    pub time_ms: Judged,
    pub core_ms: Judged,
    pub threads_used: Judged,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetPair {
    pub target: String,
    pub kind: String,
    #[serde(flatten)]
    pub numbers: Numbers,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OnlyIn {
    pub target: String,
    pub before: Did,
    pub after: Did,
}

/// What a target did in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Did {
    Ran,
    Reused,
    Absent,
}

/// `before` against `after`, with `history`, the kept commands of their projects, oldest first.
pub fn two_runs(before: &Command, after: &Command, history: &[Command]) -> TwoRuns {
    let others: Vec<&Command> = (history.iter().rev())
        .filter(|run| run.id != before.id && run.id != after.id)
        .collect();
    let one = |run: &Command| One {
        about: about(run),
        cost: Cost::of([run]),
        grant: grant(run),
    };
    let unlike = unlike(before, after);
    let like = unlike.is_empty().then(|| usual_runs(before, &others));
    TwoRuns {
        before: one(before),
        after: one(after),
        unlike,
        stages: stage_pairs(before, after),
        run: numbers(Sample::run(before), Sample::run(after), like.as_deref()),
        targets: targets(before, after, &others),
        only_in: only_in(before, after),
    }
}

fn unlike(before: &Command, after: &Command) -> Vec<Unlike> {
    let mut why = Vec::new();
    if before.project != after.project {
        why.push(Unlike::Project);
    }
    match (&before.args, &after.args) {
        (Some(was), Some(is)) if (&before.command, was) != (&after.command, is) => {
            why.push(Unlike::Words);
        }
        (Some(_), Some(_)) => {}
        _ => why.push(Unlike::UnknownWords),
    }
    if [before, after].map(Command::result) != [outcome::PASSED; 2] {
        why.push(Unlike::Result);
    }
    let work = |run: &Command| RunKey::work_of(run);
    if work(before) != work(after) {
        why.push(Unlike::Work);
    }
    why
}

/// The last green runs like `run`.
fn usual_runs(run: &Command, others: &[&Command]) -> Vec<Sample> {
    let key = RunKey::of(run);
    let like = |other: &&&Command| {
        // The words are asked first, because a key costs more.
        other.result() == outcome::PASSED && other.args == run.args && RunKey::of(other) == key
    };
    let like = others.iter().filter(like).take(LAST);
    like.map(|run| Sample::run(run)).collect()
}

fn numbers(before: Sample, after: Sample, like: Option<&[Sample]>) -> Numbers {
    let judged = |number: Number| {
        let usual = number.side(like.unwrap_or_default());
        let of_two =
            |was: Number, is: Number| Verdict::of_two((was.of)(&before), (is.of)(&after), &usual);
        let (was, is) = ((number.of)(&before), (number.of)(&after));
        let verdict = like.map(|_| of_two(number, number));
        Judged {
            before: was,
            after: is,
            by: was.zip(is).and_then(|(was, is)| more_by(was, is)),
            can_be_waiting: verdict.is_some_and(|verdict| number.can_be_waiting(verdict, of_two)),
            verdict,
            usual,
        }
    };
    Numbers {
        time_ms: judged(Number::TIME),
        core_ms: judged(Number::CORE),
        threads_used: judged(Number::THREADS_USED),
    }
}

fn stage_pairs(before: &Command, after: &Command) -> Vec<StagePair> {
    let [was, is] = [before, after].map(|run| stages([run]));
    let ms = |stages: &[crate::Stage], name: &str| {
        let stage = stages.iter().find(|stage| stage.stage == name)?;
        stage.time.total().map(crate::numbers::millis)
    };
    // One list can have the stage `unknown` at its end, which the other one lacks.
    let names = if was.len() > is.len() { &was } else { &is };
    let pair = |stage: &crate::Stage| StagePair {
        stage: stage.stage,
        before_ms: ms(&was, stage.stage),
        after_ms: ms(&is, stage.stage),
    };
    names.iter().map(pair).collect()
}

fn targets(before: &Command, after: &Command, others: &[&Command]) -> Vec<TargetPair> {
    let ran = |target: &&TargetCost| !target.wall.is_zero();
    let mut pairs: Vec<(Duration, TargetPair)> = Vec::new();
    for was in before.targets.iter().filter(ran) {
        let same = |is: &&TargetCost| (&is.kind, &is.target) == (&was.kind, &was.target);
        let Some(is) = after.targets.iter().filter(ran).find(same) else {
            continue;
        };
        let key = TargetKey::of(before, was);
        let alike = is_whole_and_green(before, was)
            && is_whole_and_green(after, is)
            && key == TargetKey::of(after, is);
        let like = alike.then(|| usual_times(&key, others));
        let numbers = numbers(Sample::target(was), Sample::target(is), like.as_deref());
        let pair = TargetPair {
            target: was.target.clone(),
            kind: was.kind.clone(),
            numbers,
        };
        pairs.push((was.wall.abs_diff(is.wall), pair));
    }
    pairs.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
    pairs.into_iter().map(|(_, pair)| pair).collect()
}

/// The last times that the target ran whole and green.
fn usual_times(key: &TargetKey, others: &[&Command]) -> Vec<Sample> {
    let time = |run: &&Command| {
        let named = run.targets.iter().find(|t| t.target == key.target)?;
        let like = is_whole_and_green(run, named) && TargetKey::of(run, named) == *key;
        like.then(|| Sample::target(named))
    };
    others.iter().filter_map(time).take(LAST).collect()
}

fn only_in(before: &Command, after: &Command) -> Vec<OnlyIn> {
    let named = |run: &Command| -> Vec<String> {
        let ran = run.targets.iter().map(|t| t.target.clone());
        ran.chain(run.reused.iter().map(|r| r.target.clone()))
            .collect()
    };
    let names: BTreeSet<String> = [before, after].into_iter().flat_map(named).collect();
    let row = |target: String| {
        let (before, after) = (did(before, &target), did(after, &target));
        (before != after).then_some(OnlyIn {
            target,
            before,
            after,
        })
    };
    names.into_iter().filter_map(row).collect()
}

fn did(run: &Command, target: &str) -> Did {
    let ran = |t: &TargetCost| t.target == target && !t.wall.is_zero();
    if run.targets.iter().any(ran) {
        Did::Ran
    } else if run.reused.iter().any(|r| r.target == target) {
        Did::Reused
    } else {
        Did::Absent
    }
}
