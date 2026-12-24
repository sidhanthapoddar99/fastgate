//! The same red cause again and again. What counts is each run that met it after the first one, and
//! a run that met several counts for the one that most runs met.

use super::{About, Claim, Found, Next, Part, Rule, Sure, count, id};
use crate::compare::FEW;
use crate::numbers::past_wait;
use crate::story::known_key;
use fastgate_analytics::commands::{Command, Failed};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};

/// One cause, and the runs that met it.
pub(crate) struct Met<'a> {
    key: String,
    /// The first failure that had it.
    pub(crate) failed: &'a Failed,
    /// In the order they came in.
    pub(crate) runs: Vec<&'a Command>,
    /// What each case that met it is called, as far as the runs name them.
    pub(crate) cases: BTreeSet<&'a str>,
}

/// Every cause of these runs, those of the most runs first. A failure that says nothing of its
/// cause is in none.
pub(crate) fn met<'a>(runs: &[&'a Command]) -> Vec<Met<'a>> {
    let mut met: HashMap<String, Met<'a>> = HashMap::new();
    for run in runs.iter().copied() {
        for failed in &run.failures {
            let Some(key) = known_key(failed, run) else {
                continue;
            };
            let met = met.entry(key.clone()).or_insert(Met {
                key,
                failed,
                runs: Vec::new(),
                cases: BTreeSet::new(),
            });
            let cases = std::iter::once(&failed.case_id).chain(&failed.same_cases);
            (met.cases).extend(cases.map(String::as_str).filter(|case| !case.is_empty()));
            if met.runs.last().is_none_or(|last| last.id != run.id) {
                met.runs.push(run);
            }
        }
    }
    let mut met: Vec<Met<'a>> = met.into_values().collect();
    met.sort_by(|a, b| (Reverse(a.runs.len()), &a.key).cmp(&(Reverse(b.runs.len()), &b.key)));
    met
}

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let met = met(runs);
    let mut counted = HashSet::new();
    let mut found = Vec::new();
    for met in met.iter().take_while(|met| met.runs.len() >= FEW) {
        let claim = |run: &&'a Command| {
            let time = past_wait(run)?;
            counted.insert(run.id.as_str()).then_some(Claim {
                run,
                part: Part::PastTheWait,
                time,
            })
        };
        let claims: Vec<Claim<'a>> = met.runs.iter().skip(1).filter_map(claim).collect();
        found.extend(told(met, claims));
    }
    found
}

/// The longest line of a cause that a finding repeats.
const LONGEST: usize = 120;

fn clip(line: &str) -> String {
    match line.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    }
}

fn told<'a>(met: &Met<'a>, claims: Vec<Claim<'a>>) -> Option<Found<'a>> {
    let cause = &met.failed.cause;
    // The cause names the target and not its kind.
    let about = About {
        kind: "",
        target: &met.failed.cause.target,
    };
    let last = claims.last()?.run;
    let line = cause.lines.iter().find(|line| !line.is_empty());
    let line = line.or(cause.location.as_ref()).map(|line| clip(line));
    let line = line.unwrap_or_default();
    let times = count(met.runs.len(), "time");
    let first = match about.target.is_empty() {
        true => String::new(),
        false => format!("{about}: "),
    };
    let says = match line.is_empty() {
        true => String::new(),
        false => format!(", {line}"),
    };
    Some(Found {
        rule: Rule::SameCause,
        about: (!about.target.is_empty()).then_some(about),
        title: format!("{first}red {times}{says}"),
        message: Box::new(move |time| {
            format!("{first}red {times} for one cause, and the runs after the first took {time}")
        }),
        evidence: format!("it says: {line}"),
        sure: Sure::AtMost,
        why: "a run that was red for several causes counts whole, for the one that most runs met"
            .to_owned(),
        next: Next::Run(id(last)),
        claims,
    })
}
