//! One target sets the end of most runs. What counts of each run is the time in which only that
//! target still ran, because nothing else can end the run earlier.

use super::{Claim, Found, Next, Part, Rule, Sure, count, said};
use crate::numbers::{Time, phase};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, Phases, TargetCost};
use std::collections::BTreeMap;
use std::time::Duration;

/// What each target had alone at the end of the runs that say when their targets ran.
pub(super) struct Ends<'a> {
    of: BTreeMap<&'a str, Vec<(&'a Command, &'a TargetCost, Duration)>>,
    runs: usize,
}

impl<'a> Ends<'a> {
    pub(super) fn of(runs: &[&'a Command]) -> Self {
        let mut ends = Self {
            of: BTreeMap::new(),
            runs: 0,
        };
        for run in runs.iter().copied() {
            for target in run.targets.iter().filter(|t| t.span.is_some()) {
                ends.of.entry(&target.target).or_default();
            }
            if let Some((target, alone)) = alone_at_the_end(run) {
                let set = ends.of.entry(&target.target).or_default();
                set.push((run, target, alone));
                ends.runs += 1;
            }
        }
        ends
    }

    pub(super) fn time(&self, target: &str) -> Option<Duration> {
        let set = self.of.get(target)?;
        Some(set.iter().map(|(_, _, alone)| *alone).sum())
    }
}

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let Some(project) = runs.first().map(|run| run.project.as_str()) else {
        return Vec::new();
    };
    let mut ends = Ends::of(runs);
    let all = ends.runs;
    let most = ends.of.iter().max_by_key(|(_, set)| set.len());
    let Some(target) = most.map(|(target, _)| *target) else {
        return Vec::new();
    };
    let set = ends.of.remove(target).unwrap_or_default();
    if set.len() * 2 <= all {
        return Vec::new();
    }
    let runs = set.len();
    let by_itself = set.iter().filter(|(run, _, _)| run.targets.len() == 1);
    let by_itself = by_itself.count();
    let sum = |part: fn(&Phases) -> Option<Duration>| {
        let sum = Time::of(set.iter().map(|(_, target, _)| phase(target, part)));
        sum.total().map_or_else(|| "unknown".to_owned(), said)
    };
    let (built, tested) = (sum(|p| p.build), sum(|p| p.test));
    vec![Found {
        rule: Rule::SetsTheEnd,
        target: Some(target.to_owned()),
        message: Box::new(move |time| {
            format!(
                "{target} set the end of {runs} of {}: {time} in which nothing else still ran",
                count(all, "run")
            )
        }),
        evidence: format!(
            "it was the only target of {by_itself} of these runs. In all of them it took {built} to build and {tested} to test"
        ),
        sure: Sure::AtMost,
        why: format!(
            "so much earlier the runs had ended without {target}. A faster or a split one wins a part of it"
        ),
        next: Next::Target {
            project: project.to_owned(),
            target: target.to_owned(),
        },
        claims: (set.into_iter())
            .map(|(run, _, time)| Claim {
                run,
                part: Part::PastTheWait,
                time,
            })
            .collect(),
    }]
}
