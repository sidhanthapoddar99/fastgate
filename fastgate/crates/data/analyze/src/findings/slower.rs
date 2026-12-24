//! A target that takes longer for each of its cases than it did, and still does. Only the time in
//! which it built and tested counts, because the rest can be a wait for other targets. What counts
//! of each run since then is how much more its cases took, as far as nothing else still ran.

use super::{About, Claim, Found, Next, Part, Rule, Sure, count, said};
use crate::compare::{Number, Sample, Side, TargetKey, Verdict, is_whole_and_green};
use crate::story::alone_at_the_end;
use crate::trend::case_turns;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::local_time::Day;
use std::collections::BTreeSet;
use std::time::Duration;

/// The day from which a target took longer, for one command.
pub(super) struct Growth<'a> {
    what: TargetKey,
    about: About<'a>,
    day: Day,
    /// The versions of fastgate that first ran the target on that day.
    versions: Vec<String>,
    before: Usual,
    since: Usual,
    /// Each run since that day whose end the target set, with what counts of it.
    runs: Vec<(&'a Command, Duration)>,
}

/// The middle time that some runs built and tested, and the middle number of their cases.
struct Usual {
    work: Duration,
    cases: f64,
}

impl Growth<'_> {
    pub(super) fn time(&self) -> Duration {
        self.runs.iter().map(|(_, time)| *time).sum()
    }

    pub(super) fn began_ms(&self) -> i64 {
        self.day.from_ms
    }
}

type Ran<'a> = (&'a Command, &'a TargetCost, Sample);

/// Where the last clear change of the target's time for each case was one to more.
pub(super) fn growths<'a>(runs: &[&'a Command], about: About<'a>, days: &[Day]) -> Vec<Growth<'a>> {
    let turned = case_turns(runs, about.target, days).into_iter();
    let turned = turned.filter(|(what, _)| what.kind == about.kind);
    let growth = |(what, mut turns): (TargetKey, Vec<crate::Turn>)| {
        let last = turns.pop()?;
        let start = |name: &str| days.iter().find(|day| day.name == name);
        let day = start(&last.day)?.clone();
        let from_ms = match turns.last() {
            Some(turn) => start(&turn.day)?.from_ms,
            None => i64::MIN,
        };
        let ran = runs.iter().filter_map(|run| {
            let is_it = |t: &&TargetCost| {
                !t.wall.is_zero() && TargetKey::of(run, t) == what && is_whole_and_green(run, t)
            };
            let target = run.targets.iter().find(is_it)?;
            (run.started_ms >= from_ms).then(|| (*run, target, Sample::target(target)))
        });
        let (before, since): (Vec<Ran<'a>>, Vec<Ran<'a>>) =
            ran.partition(|(run, _, _)| run.started_ms < day.from_ms);
        // One whose cases are fewer can take longer for each and no longer for all of them. A wait
        // for others is no work, and a run that does not say what it waited proves nothing.
        let more = |number: Number| {
            let change = number.change(&samples(&before), &samples(&since));
            let middles = change.before.middle.zip(change.after.middle)?;
            (change.verdict == Verdict::More && !change.can_be_waiting).then_some(middles)
        };
        let (was, is) = more(Number::WORK_PER_CASE)?;
        more(Number::WORK)?;
        let claims = since.iter().filter_map(|(run, target, sample)| {
            let (last, alone) = alone_at_the_end(run)?;
            let longer = Duration::from_secs_f64((is - was) * sample.cases()? / 1000.0);
            let time = longer.min(alone);
            (std::ptr::eq(last, *target) && !time.is_zero()).then_some((*run, time))
        });
        Some(Growth {
            about,
            day,
            versions: last.versions,
            before: Usual::of(&before)?,
            since: Usual::of(&since)?,
            runs: claims.collect(),
            what,
        })
    };
    turned.filter_map(growth).collect()
}

fn samples(ran: &[Ran<'_>]) -> Vec<Sample> {
    ran.iter().map(|(_, _, sample)| *sample).collect()
}

impl Usual {
    fn of(ran: &[Ran<'_>]) -> Option<Self> {
        let work = Number::WORK.side(ran.iter().map(|(_, _, sample)| sample));
        let cases = Side::of(ran.iter().map(|(_, _, sample)| sample.cases()));
        Some(Self {
            work: Duration::from_secs_f64(work.middle? / 1000.0),
            cases: cases.middle?,
        })
    }

    fn told(&self) -> String {
        format!("{} for {:.0} cases", said(self.work), self.cases)
    }
}

pub(super) fn found<'a>(runs: &[&'a Command], days: &[Day]) -> Vec<Found<'a>> {
    let targets = runs.iter().flat_map(|run| &run.targets);
    let targets: BTreeSet<About<'a>> = targets.map(About::of).collect();
    let all = targets
        .into_iter()
        .flat_map(|about| growths(runs, about, days));
    all.map(told).collect()
}

fn told(growth: Growth<'_>) -> Found<'_> {
    let (n, about, day) = (growth.runs.len(), growth.about, growth.day.name);
    let versions = match growth.versions.is_empty() {
        true => String::new(),
        false => format!(
            ". It is the first day here of fastgate {}",
            growth.versions.join(", ")
        ),
    };
    Found {
        rule: Rule::GotSlower,
        about: Some(about),
        title: format!("{about}: slower since {day} in fastgate {}", growth.what.command),
        evidence: format!(
            "in fastgate {} the middle of its whole green runs built and tested {} before and {} since{versions}",
            growth.what.command,
            growth.before.told(),
            growth.since.told(),
        ),
        sure: Sure::Likely,
        why: "a run counts for as long as its cases took longer and nothing else still ran. New cases that take longer, or fewer threads for the run, make it slower too"
            .to_owned(),
        next: Next::Trend(about.target.to_owned()),
        message: Box::new(move |time| {
            format!(
                "{about} takes longer for each case since {day}, which cost {} whose end it set {time}",
                count(n, "run")
            )
        }),
        claims: (growth.runs.into_iter())
            .map(|(run, time)| Claim {
                run,
                part: Part::PastTheWait,
                time,
            })
            .collect(),
    }
}
