//! One target sets the end of most runs. What counts of each run is the time in which only that
//! target still ran, because nothing else can end the run earlier.

use super::{About, Claim, Found, Next, Part, Rule, Sure, count, said};
use crate::numbers::{Time, phase};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::insights::Most;
use fastgate_analytics::outcome;
use std::collections::BTreeMap;
use std::time::Duration;

/// What each target had alone at the end of the runs that say when all their targets ran.
pub(super) struct Ends<'a> {
    of: BTreeMap<About<'a>, Vec<(&'a Command, &'a TargetCost, Duration)>>,
    runs: usize,
}

impl<'a> Ends<'a> {
    pub(super) fn of(runs: &[&'a Command]) -> Self {
        let mut ends = Self {
            of: BTreeMap::new(),
            runs: 0,
        };
        for run in runs.iter().copied() {
            let Some((last, alone)) = alone_at_the_end(run) else {
                continue;
            };
            for target in run.targets.iter().filter(|t| t.span.is_some()) {
                ends.of.entry(About::of(target)).or_default();
            }
            let set = ends.of.entry(About::of(last)).or_default();
            set.push((run, last, alone));
            ends.runs += 1;
        }
        ends
    }

    /// What ran in these runs.
    pub(super) fn abouts(&self) -> impl Iterator<Item = About<'a>> {
        self.of.keys().copied()
    }

    /// `most`: no more than this counts of one run.
    pub(super) fn time(&self, about: About<'_>, most: Most) -> Option<Duration> {
        let set = self.of.get(&about)?.iter();
        let counts = |target: &TargetCost| match most.stopped_at {
            Some(at) => target.status != outcome::PASSED && target.wall >= at,
            None => true,
        };
        let set = set.filter(|(_, target, _)| counts(target));
        Some(set.map(|(_, _, alone)| (*alone).min(most.of_a_run)).sum())
    }
}

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let Some(project) = runs.first().map(|run| run.project.as_str()) else {
        return Vec::new();
    };
    let mut ends = Ends::of(runs);
    let all = ends.runs;
    let most = ends.of.iter().max_by_key(|(_, set)| set.len());
    let Some(about) = most.map(|(about, _)| *about) else {
        return Vec::new();
    };
    let set = ends.of.remove(&about).unwrap_or_default();
    if set.len() * 2 <= all {
        return Vec::new();
    }
    let runs = set.len();
    let by_itself = set.iter().filter(|(run, _, _)| run.targets.len() == 1);
    let by_itself = by_itself.count();
    let repeated: Duration = set
        .iter()
        .filter(|(_, target, _)| repeated_unopened(target))
        .map(|(_, _, alone)| *alone)
        .sum();
    let total_alone: Duration = set.iter().map(|(_, _, alone)| *alone).sum();
    let phases = phases(set.iter().map(|(_, target, _)| *target));
    let mut evidence = match by_itself {
        0 => phases,
        _ => format!("it was the only check of {by_itself} of these runs. {phases}"),
    };
    if !repeated.is_zero() {
        let needed = total_alone.saturating_sub(repeated);
        evidence.push_str(&format!(
            ". Of that, {} was repeated on unopened recipe files and {} was needed",
            said(repeated),
            said(needed)
        ));
    }
    vec![Found {
        rule: Rule::SetsTheEnd,
        about: Some(about),
        title: format!("{about}: set the end of {runs} of {}", count(all, "run")),
        message: Box::new(move |time| {
            format!(
                "{about} set the end of {runs} of {}: {time} in which nothing else still ran",
                count(all, "run")
            )
        }),
        evidence,
        sure: Sure::AtMost,
        why: format!(
            "so much earlier the runs had ended without {about}. A faster or a split one wins a part of it"
        ),
        next: Next::Target {
            project: project.to_owned(),
            target: about.target.to_owned(),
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

pub(super) fn explain_filter(found: &mut Found<'_>, filtered: Duration, total: Duration) {
    found.evidence.push_str(&format!(
        ". Runs that named files or tests accounted for {} of the {} it ran alone",
        said(filtered),
        said(total)
    ));
    found.why = format!(
        "Splitting the check can only help runs without a filter. Those account for {}",
        said(total - filtered)
    );
}

fn repeated_unopened(target: &TargetCost) -> bool {
    target
        .rerun_cause
        .as_ref()
        .is_some_and(|c| c.recipes.iter().any(|r| r.unopened_proven))
}

/// How long the target built and tested in these runs, and in how many of them nobody knows.
fn phases<'a>(ran: impl Iterator<Item = &'a TargetCost> + Clone) -> String {
    let built = Time::of(ran.clone().map(|target| phase(target, |p| p.build)));
    let tested = Time::of(ran.clone().map(|target| phase(target, |p| p.test)));
    let Some((building, testing)) = built.total().zip(tested.total()) else {
        return "The records do not say how long it built and tested".to_owned();
    };
    let of = match built.unknown() {
        0 => "all of them".to_owned(),
        unknown => format!("those that say it, all but {unknown},"),
    };
    format!(
        "In {of} it took {} to build and {} to test",
        said(building),
        said(testing)
    )
}
