//! One target over time: the middle of its times on each day and with each version of fastgate,
//! and the days from which it was another one.

use crate::compare::{Change, FEW, Number, Sample, Side, Sides, TargetKey, is_whole_and_green};
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::Day;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trend {
    pub what: TargetKey,
    /// How often it ran whole and green. Only these times count.
    pub runs: usize,
    /// How often it did not: some of its cases, or not green.
    pub left_out: usize,
    /// The days on which it ran, oldest first.
    pub days: Vec<OfDay>,
    /// The versions of fastgate that ran it, in the order of their first run of it.
    pub versions: Vec<OfVersion>,
    /// For each number the days from which it was clearly another one than before, oldest first.
    pub time_turns: Vec<Turn>,
    pub core_turns: Vec<Turn>,
    pub threads_turns: Vec<Turn>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfDay {
    /// The local day, `2026-12-19`.
    pub day: String,
    pub runs: usize,
    #[serde(flatten)]
    pub sides: Sides,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OfVersion {
    pub fastgate: String,
    pub runs: usize,
    #[serde(flatten)]
    pub sides: Sides,
}

/// The days since the turn before it against the days from it to the next one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Turn {
    pub day: String,
    /// The versions of fastgate that first ran the target on that day.
    pub versions: Vec<String>,
    pub change: Change,
}

/// Every time a target ran whole and green, oldest first.
struct Series<'a> {
    runs: Vec<(&'a Command, Sample)>,
    left_out: usize,
}

/// `target` in these runs, oldest first, once for each project and command that ran it, the most
/// runs first. `days` are the local days of the runs, oldest first.
pub fn trend(runs: &[&Command], target: &str, days: &[Day]) -> Vec<Trend> {
    let mut trends: Vec<Trend> = (series(runs, target).into_iter())
        .map(|(what, series)| of(what, &series, days))
        .collect();
    trends.sort_by_key(|trend| Reverse(trend.runs));
    trends
}

/// The days from which `target` clearly built and tested longer or shorter for each case.
pub(crate) fn case_turns(
    runs: &[&Command],
    target: &str,
    days: &[Day],
) -> Vec<(TargetKey, Vec<Turn>)> {
    let turned = |(what, series): (TargetKey, Series<'_>)| {
        let (days, versions) = (by_day(&series, days), by_version(&series));
        (what, turns(&days, &versions, Number::WORK_PER_CASE))
    };
    series(runs, target).into_iter().map(turned).collect()
}

fn series<'a>(runs: &[&'a Command], target: &str) -> BTreeMap<TargetKey, Series<'a>> {
    let mut found: BTreeMap<TargetKey, Series<'a>> = BTreeMap::new();
    for run in runs {
        let ran = (run.targets.iter()).filter(|t| t.target == target && !t.wall.is_zero());
        for target in ran {
            let series = found.entry(TargetKey::of(run, target)).or_insert(Series {
                runs: Vec::new(),
                left_out: 0,
            });
            match is_whole_and_green(run, target) {
                true => series.runs.push((run, Sample::target(target))),
                false => series.left_out += 1,
            }
        }
    }
    found
}

fn of(what: TargetKey, series: &Series<'_>, days: &[Day]) -> Trend {
    let (days, versions) = (by_day(series, days), by_version(series));
    let turns = |number| turns(&days, &versions, number);
    Trend {
        what,
        runs: series.runs.len(),
        left_out: series.left_out,
        time_turns: turns(Number::TIME),
        core_turns: turns(Number::CORE),
        threads_turns: turns(Number::THREADS_USED),
        days: (days.iter())
            .map(|(day, samples)| OfDay {
                day: day.name.clone(),
                runs: samples.len(),
                sides: Sides::of(samples),
            })
            .collect(),
        versions: (versions.iter())
            .map(|version| OfVersion {
                fastgate: version.name.to_owned(),
                runs: version.samples.len(),
                sides: Sides::of(&version.samples),
            })
            .collect(),
    }
}

/// The samples of each day that has one.
fn by_day<'a>(series: &Series<'_>, days: &'a [Day]) -> Vec<(&'a Day, Vec<Sample>)> {
    let mut found: Vec<(&Day, Vec<Sample>)> = Vec::new();
    for (run, sample) in &series.runs {
        let next = days.partition_point(|day| day.from_ms <= run.started_ms);
        let Some(day) = next.checked_sub(1).map(|at| &days[at]) else {
            continue;
        };
        match found.last_mut().filter(|(last, _)| *last == day) {
            Some((_, samples)) => samples.push(*sample),
            None => found.push((day, vec![*sample])),
        }
    }
    found
}

struct Version<'a> {
    name: &'a str,
    first_ms: i64,
    samples: Vec<Sample>,
}

fn by_version<'a>(series: &Series<'a>) -> Vec<Version<'a>> {
    let mut found: Vec<Version<'_>> = Vec::new();
    for (run, sample) in &series.runs {
        match found.iter_mut().find(|v| v.name == run.fastgate) {
            Some(version) => version.samples.push(*sample),
            None => found.push(Version {
                name: &run.fastgate,
                first_ms: run.started_ms,
                samples: vec![*sample],
            }),
        }
    }
    found
}

/// The numbers of one day's runs, in the order of the days.
type Numbers<'a> = (&'a Day, Vec<Option<f64>>);

fn turns(days: &[(&Day, Vec<Sample>)], versions: &[Version<'_>], number: Number) -> Vec<Turn> {
    let numbers: Vec<Numbers<'_>> = (days.iter())
        .map(|(day, samples)| (*day, samples.iter().map(number.of).collect()))
        .collect();
    // Each part with its samples: the parts are the days in their order.
    let mut rest = days;
    let parts: Vec<(&Day, Vec<Sample>)> = (parts(&numbers).iter())
        .filter_map(|part| {
            let (days, later) = rest.split_at(part.len());
            rest = later;
            let samples = days.iter().flat_map(|(_, samples)| samples.iter().copied());
            Some((part.first()?.0, samples.collect()))
        })
        .collect();
    let turn = |pair: &[(&Day, Vec<Sample>)]| {
        let change = number.change(&pair[0].1, &pair[1].1);
        let day = pair[1].0;
        let new = |version: &&Version<'_>| (day.from_ms..day.until_ms).contains(&version.first_ms);
        // A part can be cut again, and what is left of it may no longer differ from the next one.
        (change.verdict.is_clear()).then(|| Turn {
            day: day.name.clone(),
            versions: (versions.iter().filter(new))
                .map(|version| version.name.to_owned())
                .collect(),
            change,
        })
    };
    parts.windows(2).filter_map(turn).collect()
}

/// The days cut where the number changed, each part cut again as long as it has such a day.
fn parts<'a, 'b>(days: &'b [Numbers<'a>]) -> Vec<&'b [Numbers<'a>]> {
    let Some(stretch) = other_stretch(days) else {
        return vec![days];
    };
    let (before, after) = (&days[..stretch.start], &days[stretch.end..]);
    let mut found = [parts(before), parts(&days[stretch])].concat();
    if !after.is_empty() {
        found.extend(parts(after));
    }
    found
}

/// The stretch of days whose number is clearly another one than that of all the other days: from
/// a day to the last one, or some days in the middle, such as a week in which a target was slow.
/// Of several the one that parts the days best: the runs lie closest to the middle of their side.
fn other_stretch(days: &[Numbers<'_>]) -> Option<Range<usize>> {
    let of_day = |(at, day): (usize, &Numbers<'_>)| {
        day.1
            .iter()
            .map(move |value| (at, *value))
            .collect::<Vec<_>>()
    };
    // In order once, so no stretch sorts them again.
    let mut values: Vec<(usize, Option<f64>)> = days.iter().enumerate().flat_map(of_day).collect();
    values.sort_by(|a, b| (a.1.unwrap_or(f64::MAX)).total_cmp(&b.1.unwrap_or(f64::MAX)));
    let mut best: Option<(f64, Range<usize>)> = None;
    for start in 1..days.len() {
        for end in start + 1..=days.len() {
            let stretch = start..end;
            let (inside, others): (Vec<_>, Vec<_>) =
                values.iter().partition(|(day, _)| stretch.contains(day));
            let sides = [&others, &inside].map(|v| Side::of(v.iter().map(|(_, value)| *value)));
            // There are far more stretches in the middle, so one of them needs more runs to show
            // that it is no chance.
            let few = if end == days.len() { FEW } else { 2 * FEW };
            let misfit = misfit(&others, &sides[0]) + misfit(&inside, &sides[1]);
            let enough = sides.iter().all(|side| side.runs >= few);
            let [others, inside] = sides;
            if enough
                && Change::between(others, inside).verdict.is_clear()
                && best.as_ref().is_none_or(|(least, _)| misfit < *least)
            {
                best = Some((misfit, stretch));
            }
        }
    }
    best.map(|(_, stretch)| stretch)
}

/// How far the values are from the middle of their side, together.
fn misfit(values: &[(usize, Option<f64>)], side: &Side) -> f64 {
    let middle = side.middle.unwrap_or_default();
    let known = values.iter().filter_map(|(_, value)| *value);
    known.map(|value| (value - middle).abs()).sum()
}
