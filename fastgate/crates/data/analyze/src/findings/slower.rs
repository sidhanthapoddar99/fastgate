//! A target that got slower and still is. What counts of each run since then is how much longer the
//! middle run took than the middle one before.

use super::{Claim, Found, Next, Part, Rule, Sure, count, said};
use crate::compare::{TargetKey, Verdict, is_whole_and_green};
use crate::trend::{Turn, trend};
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::Day;
use std::collections::BTreeSet;
use std::time::Duration;

/// The day from which a target took longer, for one command.
pub(super) struct Growth<'a> {
    what: TargetKey,
    turn: Turn,
    by: Duration,
    /// Each run since that day, with what counts of it.
    runs: Vec<(&'a Command, Duration)>,
}

impl Growth<'_> {
    pub(super) fn time(&self) -> Duration {
        self.runs.iter().map(|(_, time)| *time).sum()
    }
}

/// Where the last clear change of the target's time was one to more.
pub(super) fn growths<'a>(runs: &[&'a Command], target: &str, days: &[Day]) -> Vec<Growth<'a>> {
    let trends = trend(runs, target, days).into_iter();
    let growth = |mut trend: crate::Trend| {
        let turn = trend.time_turns.pop()?;
        let (was, is) = (turn.change.before.middle?, turn.change.after.middle?);
        let day = days.iter().find(|day| day.name == turn.day)?;
        if turn.change.verdict != Verdict::More {
            return None;
        }
        let by = Duration::from_secs_f64((is - was).max(0.0) / 1000.0);
        let since = runs.iter().filter(|run| run.started_ms >= day.from_ms);
        let ran = since.filter_map(|run| {
            let is_it = |t: &&_| TargetKey::of(run, t) == trend.what && is_whole_and_green(run, t);
            let ran = run.targets.iter().find(is_it)?;
            Some((*run, by.min(ran.wall)))
        });
        Some(Growth {
            runs: ran.collect(),
            what: trend.what,
            turn,
            by,
        })
    };
    trends.filter_map(growth).collect()
}

pub(super) fn found<'a>(runs: &[&'a Command], days: &[Day]) -> Vec<Found<'a>> {
    let targets = runs.iter().flat_map(|run| &run.targets);
    let targets: BTreeSet<&str> = targets.map(|t| t.target.as_str()).collect();
    let all = targets.into_iter().flat_map(|t| growths(runs, t, days));
    all.map(told).collect()
}

fn told(growth: Growth<'_>) -> Found<'_> {
    let Growth {
        what,
        turn,
        by,
        runs,
        ..
    } = growth;
    let (n, target, day) = (runs.len(), what.target.clone(), turn.day);
    let ms = |side: Option<f64>| {
        said(Duration::from_secs_f64(
            side.unwrap_or_default().max(0.0) / 1000.0,
        ))
    };
    let versions = match turn.versions.is_empty() {
        true => String::new(),
        false => format!(
            ". It is the first day here of fastgate {}",
            turn.versions.join(", ")
        ),
    };
    Found {
        rule: Rule::GotSlower,
        target: Some(target.clone()),
        evidence: format!(
            "in fastgate {} the middle of its whole green runs took {} before and {} since{versions}",
            what.command,
            ms(turn.change.before.middle),
            ms(turn.change.after.middle),
        ),
        sure: Sure::Likely,
        why: format!(
            "{} counts for each run since that day. More tests make a target slower too",
            said(by)
        ),
        next: Next::Trend(target.clone()),
        message: Box::new(move |time| {
            format!(
                "{target} is slower since {day}, which cost its {} {time}",
                count(n, "whole run")
            )
        }),
        claims: (runs.into_iter())
            .map(|(run, time)| Claim {
                run,
                part: Part::PastTheWait,
                time,
            })
            .collect(),
    }
}
