//! A target whose usual time grew against the days before, by the same sum as on Speed.

use super::{Saved, Suggestion, Try, Unit, Week, about};
use crate::copy::{SLOWEST, slowest};
use crate::fmt;
use crate::model::speed::{Change, SpeedRow};
use crate::model::sum::{Ratio, Sum, ratio};
use crate::model::totals::{Split, Totals};

pub(super) fn all(week: &Week<'_>) -> Vec<Suggestion> {
    let slower = week.speed.iter().filter_map(|r| match r.change {
        Change::Slower { by, pct } => Some(one(week, r, by, pct)),
        _ => None,
    });
    slower.collect()
}

/// Only a full run takes the usual time. A run of one test and one that failed early are in the
/// time of now, and not in the saving.
fn one(week: &Week<'_>, r: &SpeedRow, by: u64, pct: u32) -> Suggestion {
    let mut made = made(week, r, by, pct);
    if let Some(unit) = made.unit.clone() {
        super::stored::trend_of(week, &unit, &mut made);
    }
    made
}

fn made(week: &Week<'_>, r: &SpeedRow, by: u64, pct: u32) -> Suggestion {
    let unit = Unit::of(r);
    let (place, runs) = (week.place(&unit), r.whole_runs as u64);
    let time = week.a_day(by as f64, runs);
    // Only tests have times of their own.
    let first = (r.kind == "test").then(|| Try {
        command: slowest(&r.target),
        folder: week.folder_of(&r.project),
        says: SLOWEST,
    });
    Suggestion {
        saves: Saved {
            time: Some(time),
            ..Saved::default()
        },
        now: Some(week.takes(r)),
        why: why(r, pct),
        worked: Some(format!(
            "{} more for each of its {} is {} a day.",
            fmt::took(by),
            fmt::count(runs, "full run", "full runs"),
            about(time)
        )),
        first,
        seen: Some(format!(
            "{} · {} → {}",
            fmt::count(runs, "full run", "full runs"),
            fmt::took(r.before.unwrap_or(0)),
            fmt::took(r.usual.unwrap_or(0))
        )),
        ..Suggestion::new(
            "slower",
            &unit,
            place,
            format!("Find what made it {} slower", fmt::took(by)),
        )
    }
}

fn why(r: &SpeedRow, pct: u32) -> String {
    let usual = format!(
        "Usually {} in full, and {} the week before: {pct}% more.",
        fmt::took(r.usual.unwrap_or(0)),
        fmt::took(r.before.unwrap_or(0))
    );
    built(r).map_or(usual.clone(), |built| format!("{usual} {built}"))
}

/// How the time to build one run changed, when every run said it. A plain command never says when
/// it builds, so its 0 is not a time.
fn built(r: &SpeedRow) -> Option<String> {
    let told = |t: &Totals| Split::of(t).is_some_and(|split| !split.untold);
    if !told(&r.totals) || !told(&r.totals_before) {
        return None;
    }
    let of = |sum: &Sum, runs: u64| match ratio(sum, &Sum::exactly(runs)) {
        Ratio::Exact(ms) => Some(ms as u64),
        _ => None,
    };
    let now = of(&r.totals.build_ms, r.totals.runs)?;
    let before = of(&r.totals_before.build_ms, r.totals_before.runs)?;
    Some(format!(
        "On average a run builds for {}, and built for {} before.",
        fmt::took(now),
        fmt::took(before)
    ))
}
