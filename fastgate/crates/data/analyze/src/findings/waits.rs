//! Waiting for threads or for memory, and of that the time in which other runs held enough of it
//! and did not use it. What counts of each run is its wait in line.

use super::{Claim, Found, Next, Part, Rule, Sure, count, id, said};
use crate::numbers::{core_of, millis};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, for_what};
use std::collections::BTreeMap;
use std::time::Duration;

/// What the queue hands out.
struct Thing {
    name: &'static str,
    waited: Rule,
    unused: Rule,
    /// What the run was granted, and how much of it stood unused on average while it was held, in
    /// the same whole numbers.
    granted: fn(&Command) -> Option<i64>,
    idle: fn(&Command, Duration) -> Option<i64>,
    how: &'static str,
}

const THINGS: [Thing; 2] = [
    Thing {
        name: "threads",
        waited: Rule::WaitedForThreads,
        unused: Rule::ThreadsUnused,
        granted: |run| Some(i64::from(run.grant_threads?) * 1000),
        idle: |run, held| {
            let granted = f64::from(run.grant_threads?);
            let used = core_of(run).whole()?.as_secs_f64() / held.as_secs_f64();
            // Thousandths of a thread, so that sums of them are exact.
            #[expect(clippy::cast_possible_truncation, reason = "far below the limit")]
            Some(((granted - used).max(0.0) * 1000.0) as i64)
        },
        how: "from the threads each run used on average",
    },
    Thing {
        name: "memory",
        waited: Rule::WaitedForMemory,
        unused: Rule::MemoryUnused,
        granted: |run| i64::try_from(run.grant_bytes?).ok(),
        idle: |run, _| {
            // Targets that ran one after another never held all their peaks at once.
            let peaks: Option<u64> = run.targets.iter().map(|t| t.peak_bytes).sum();
            i64::try_from(run.grant_bytes?.saturating_sub(peaks?)).ok()
        },
        how: "from the most memory each target took at once",
    },
];

pub(super) fn found<'a>(runs: &[&'a Command], machine: &[&Command]) -> Vec<Found<'a>> {
    THINGS
        .iter()
        .flat_map(|thing| of(thing, runs, machine))
        .collect()
}

fn of<'a>(thing: &'static Thing, runs: &[&'a Command], machine: &[&Command]) -> Vec<Found<'a>> {
    let words = format!("for {}", thing.name);
    let waited = |run: &&'a Command| {
        let kind = run.wait_kind.as_deref().and_then(for_what)?;
        let waited = run.parts.as_ref().ok()?.waited;
        (kind == words && !waited.is_zero()).then_some(Claim {
            run,
            part: Part::InLine,
            time: waited,
        })
    };
    let waits: Vec<Claim<'a>> = runs.iter().filter_map(waited).collect();
    let Some(longest) = waits.iter().max_by_key(|claim| claim.time) else {
        return Vec::new();
    };
    let unused = unused(thing, &waits, machine);
    let (n, name) = (waits.len(), thing.name);
    let waited = Found {
        rule: thing.waited,
        target: None,
        message: Box::new(move |time| format!("{} waited {time} for {name}", count(n, "run"))),
        evidence: format!(
            "that is {:.0}% of the runs, and the longest of these waits took {}",
            share(n, runs.len()),
            said(longest.time)
        ),
        sure: Sure::Measured,
        why: format!(
            "a wait counts whole for what held it the longest. Fewer runs at once, or narrower ones, wait less for {name}"
        ),
        next: Next::Run(id(longest.run)),
        claims: waits,
    };
    std::iter::once(waited).chain(unused).collect()
}

/// The waits in which other runs held as much unused as the waiting run then was granted.
fn unused<'a>(thing: &Thing, waits: &[Claim<'a>], machine: &[&Command]) -> Option<Found<'a>> {
    let held: Vec<Held<'_>> = (machine.iter())
        .filter_map(|run| Held::of(thing, run))
        .collect();
    let levels = levels(&held);
    let claims: Vec<Claim<'a>> = (waits.iter())
        .filter_map(|wait| {
            let need = (thing.granted)(wait.run)?;
            let from = wait.run.started_ms;
            let until = from.saturating_add(whole_ms(wait.time));
            let time = enough(&levels, (from, until), need).min(wait.time);
            (!time.is_zero()).then_some(Claim { time, ..*wait })
        })
        .collect();
    let (granted, idle) = held.iter().fold((0.0, 0.0), |(granted, idle), held| {
        let long = held.long();
        (granted + held.granted * long, idle + held.idle_now() * long)
    });
    let ((project, target), share) = most_unused(&held, idle)?;
    let whose = match claims.first()?.run.project == project {
        true => target.to_owned(),
        false => format!("{target} of {project}"),
    };
    let (n, name) = (claims.len(), thing.name);
    Some(Found {
        rule: thing.unused,
        target: None,
        message: Box::new(move |time| {
            format!(
                "{} waited {time} for {name} that other runs held and did not use",
                count(n, "run")
            )
        }),
        evidence: format!(
            "of the {name} that all runs here held, {:.0}% stood unused, and {share:.0}% of that in runs whose end {whose} set",
            100.0 * idle / granted
        ),
        sure: Sure::Likely,
        why: format!(
            "worked out {}. The wait counts while others held at least as much unused as the waiting run was then granted. The records do not say behind which run it waited",
            thing.how
        ),
        next: Next::Target {
            project: project.to_owned(),
            target: target.to_owned(),
        },
        claims,
    })
}

/// A run while it held its grant.
struct Held<'a> {
    from_ms: i64,
    until_ms: i64,
    granted: f64,
    idle: i64,
    /// Its project and the target that set its end.
    target: Option<(&'a str, &'a str)>,
}

impl<'a> Held<'a> {
    fn of(thing: &Thing, run: &'a Command) -> Option<Self> {
        let waited = run.parts.as_ref().ok()?.waited;
        let held = run.whole.saturating_sub(waited);
        if held.is_zero() || run.targets.is_empty() {
            return None;
        }
        let from_ms = run.started_ms.saturating_add(whole_ms(waited));
        Some(Self {
            from_ms,
            until_ms: from_ms.saturating_add(whole_ms(held)),
            granted: as_float((thing.granted)(run)?),
            idle: (thing.idle)(run, held)?,
            target: alone_at_the_end(run)
                .map(|(target, _)| (run.project.as_str(), target.target.as_str())),
        })
    }

    fn long(&self) -> f64 {
        as_float(self.until_ms - self.from_ms)
    }

    fn idle_now(&self) -> f64 {
        as_float(self.idle)
    }
}

/// The target whose runs held the most unused, and its share of it in percent.
fn most_unused<'a>(held: &[Held<'a>], all: f64) -> Option<((&'a str, &'a str), f64)> {
    let mut of: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    for held in held {
        if let Some(target) = held.target {
            *of.entry(target).or_default() += held.idle_now() * held.long();
        }
    }
    let (target, most) = of.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
    (most > 0.0).then(|| (target, 100.0 * most / all))
}

#[expect(clippy::cast_precision_loss, reason = "a share needs no exact number")]
fn share(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole as f64
}

/// How much stood unused from each moment to the next one.
fn levels(held: &[Held<'_>]) -> Vec<(i64, i64)> {
    let mut steps: BTreeMap<i64, i64> = BTreeMap::new();
    for held in held {
        *steps.entry(held.from_ms).or_default() += held.idle;
        *steps.entry(held.until_ms).or_default() -= held.idle;
    }
    let mut level = 0;
    let steps = steps.into_iter().map(|(at, step)| {
        level += step;
        (at, level)
    });
    steps.collect()
}

/// For how long of this time at least `need` stood unused.
fn enough(levels: &[(i64, i64)], (from, until): (i64, i64), need: i64) -> Duration {
    let first = levels
        .partition_point(|(at, _)| *at <= from)
        .saturating_sub(1);
    let mut found = 0;
    for (nth, (at, level)) in levels.iter().enumerate().skip(first) {
        if *at >= until {
            break;
        }
        let end = levels.get(nth + 1).map_or(until, |(next, _)| *next);
        if *level >= need {
            found += end.min(until).saturating_sub((*at).max(from)).max(0);
        }
    }
    Duration::from_millis(u64::try_from(found).unwrap_or_default())
}

fn whole_ms(time: Duration) -> i64 {
    i64::try_from(millis(time)).unwrap_or(i64::MAX)
}

#[expect(clippy::cast_precision_loss, reason = "a share needs no exact number")]
fn as_float(n: i64) -> f64 {
    n as f64
}
