//! A test that runs each time because one thing keeps every pass of it from counting, though nobody
//! asked for that. What counts of a run is how much earlier a pass could have ended it: the time
//! the test ran alone at the end, without what it waited there.

use super::{About, Claim, Found, Next, Part, Rule, Sure, count, id, since};
use crate::compare::FEW;
use crate::numbers::{own_time, phase};
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, TargetCost, WhyRan};
use fastgate_analytics::local_time::Day;
use fastgate_analytics::outcome::{FAILED, PASSED};
use fastgate_base::no_pass;
use fastgate_diag::codes::run::NO_PASS_COUNTS;
use std::collections::{BTreeMap, HashSet};

const TEST: &str = "test";
/// Says in every reason of this kind that the config asked for it.
const ON_PURPOSE: &str = "`reuse: false`";
const NO_READS: &str = "has no `reads`";
/// The programs that start containers, each also the start of its compose command's name.
const ENGINES: [&str; 3] = ["docker", "podman", "nerdctl"];

/// A whole run that ended, and why no pass could answer for the test in it.
type Refused<'a> = (&'a Command, &'a str);

pub(super) fn found<'a>(runs: &[&'a Command], days: &[Day], improve: bool) -> Vec<Found<'a>> {
    let reused = runs.iter().flat_map(|run| &run.reused);
    let reused: HashSet<&str> = reused.map(|reused| reused.target.as_str()).collect();
    let mut whole: BTreeMap<&'a str, Vec<Option<Refused<'a>>>> = BTreeMap::new();
    for run in runs.iter().filter(|run| could_reuse(run)) {
        for target in run.targets.iter().filter(|target| ended(target)) {
            let refused = refusal(target).map(|why| (*run, why));
            whole.entry(&target.target).or_default().push(refused);
        }
    }
    let never = whole
        .into_iter()
        .filter(|(target, _)| !reused.contains(target));
    never
        .filter_map(|(target, runs)| told(target, &same(runs)?, days, improve))
        .collect()
}

/// A run of chosen cases, and one that was to run everything, say nothing of a whole pass.
fn could_reuse(run: &Command) -> bool {
    run.filter.is_none() && !run.asked_for_new_runs()
}

fn ended(target: &TargetCost) -> bool {
    target.kind == TEST
        && !target.wall.is_zero()
        && matches!(target.status.as_str(), PASSED | FAILED)
}

/// What keeps every pass of the test from counting. `None` when the run does not say it, says it of
/// one pass or one run alone, or the config asked for it.
fn refusal(target: &TargetCost) -> Option<&str> {
    let why = target.why_ran.as_ref();
    let why = why.filter(|why| why.is(WhyRan::REFUSED))?.name.as_deref()?;
    let of_the_test = !why.contains(ON_PURPOSE)
        && ![no_pass::ONE_PASS, no_pass::NONE]
            .iter()
            .any(|start| why.starts_with(start))
        && ![no_pass::PARTS, no_pass::NOT_LOOKED].contains(&why);
    // A gate words it in another way than a run.
    let why = match why.contains(NO_READS) {
        true => no_pass::MISSING_READS,
        false => why,
    };
    of_the_test.then_some(why)
}

/// The runs when there are enough of them and each has the same reason.
fn same(runs: Vec<Option<Refused<'_>>>) -> Option<Vec<Refused<'_>>> {
    let runs: Vec<Refused<'_>> = runs.into_iter().collect::<Option<_>>()?;
    let same = runs.iter().all(|(_, why)| *why == runs[0].1);
    (same && runs.len() >= FEW).then_some(runs)
}

fn told<'a>(
    target: &'a str,
    runs: &[Refused<'a>],
    days: &[Day],
    improve: bool,
) -> Option<Found<'a>> {
    let ((first, why), (last, _)) = (*runs.first()?, *runs.last()?);
    let whole = count(runs.len(), "whole run");
    let title = format!("{target}: no pass could count in {whole}");
    let code = if improve { NO_PASS_COUNTS.id } else { "" };
    let since = since(days, first.started_ms);
    let answer = answer(why).map_or_else(String::new, |answer| format!(" {answer}"));
    Some(Found {
        rule: Rule::NeverCounts,
        about: Some(About { kind: TEST, target }),
        claims: runs
            .iter()
            .filter_map(|&(run, _)| claim(run, target))
            .collect(),
        title: format!("{code}  {title}").trim_start().to_owned(),
        evidence: format!(
            "each of its {whole}{since} gave this one reason, and none reused a pass"
        ),
        message: Box::new(move |time| {
            format!(
                "{target} ran in full in each of its {whole}{since} for one reason: {why}.{answer} Passes could have saved at most {time}."
            )
        }),
        sure: Sure::AtMost,
        why: format!(
            "so much earlier the runs had ended if a pass had answered for {target}, which ran last in them"
        ),
        next: Next::Why {
            target: target.to_owned(),
            run: id(last),
        },
    })
}

fn claim<'a>(run: &'a Command, target: &str) -> Option<Claim<'a>> {
    let (last, alone) = alone_at_the_end(run)?;
    let locked = phase(last, |phases| phases.lock_wait).unwrap_or_default();
    let time = alone.min(own_time(last).saturating_sub(locked));
    let is_it = last.kind == TEST && last.target == target && !time.is_zero();
    is_it.then_some(Claim {
        run,
        part: Part::PastTheWait,
        time,
    })
}

/// What to write, when the config has an answer to the reason.
fn answer(why: &str) -> Option<&'static str> {
    if why == no_pass::MISSING_READS {
        return Some(
            "Name what it opens in `reads`, or write `reads: []` when it opens only files of its boundary.",
        );
    }
    let program = why.split('`').nth(1)?;
    let starts_containers = ENGINES.iter().any(|engine| program.starts_with(engine));
    (starts_containers && why.contains("no file shows")).then_some(
        "Name the images that its containers start from, such as `container-images: [\"postgres:18\"]`, or write `container-images: []` when every call is a fake.",
    )
}
