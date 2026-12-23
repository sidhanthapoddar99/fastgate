//! Work done again with nothing changed: a green command repeated, a target that never reuses its
//! pass, and a target that is red one time and green the next.
//!
//! Nothing changed between two runs when they were in the same worktree at the same commit, with
//! the same version of fastgate, and the newest uncommitted file was saved at the same moment. A
//! run that does not say one of these is left out, because its state is not known.

use super::{Claim, Found, Next, Part, Rule, Sure, count, id};
use crate::compare::{FEW, is_whole_and_green};
use crate::numbers::past_wait;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::outcome;
use std::collections::{BTreeMap, HashMap, HashSet};

const UNCHANGED: &str = "nothing changed as far as the records tell: the same commit, the same version of fastgate, and the newest uncommitted file saved at the same moment. A run that does not say all of these does not count";

/// What a run ran on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct State<'a> {
    worktree: &'a str,
    commit: &'a str,
    saved_ms: i64,
    fastgate: &'a str,
}

impl<'a> State<'a> {
    /// `None` when it is not known, or changed while the run was on.
    fn of(run: &'a Command) -> Option<Self> {
        if run.worktree.is_empty() || run.edited.is_some() {
            return None;
        }
        Some(Self {
            worktree: &run.worktree,
            commit: run.commit.as_deref()?,
            saved_ms: run.saved_ms?,
            fastgate: &run.fastgate,
        })
    }
}

type Stated<'a> = (&'a Command, State<'a>);

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let known = |run: &&'a Command| Some((*run, State::of(run)?));
    let known: Vec<Stated<'a>> = runs.iter().filter_map(known).collect();
    let mut found = never_reused(runs, &known);
    found.extend(repeated(&known));
    found.extend(red_and_green(&known));
    found
}

fn past_the_wait<'a>(run: &'a Command) -> Option<Claim<'a>> {
    Some(Claim {
        run,
        part: Part::PastTheWait,
        time: past_wait(run)?,
    })
}

/// The green commands that had been green with the same words.
fn repeated<'a>(known: &[Stated<'a>]) -> Option<Found<'a>> {
    let mut green = HashSet::new();
    let mut claims = Vec::new();
    for (run, state) in known {
        let Some(args) = &run.args else { continue };
        // One that ran no target answered from its passes.
        if run.result() != outcome::PASSED || run.targets.is_empty() {
            continue;
        }
        if !green.insert((*state, &run.command, args, &run.filter)) {
            claims.extend(past_the_wait(run));
        }
    }
    let last = claims.last()?.run;
    let chose = claims.iter().filter(|c| c.run.filter.is_some()).count();
    let n = claims.len();
    Some(Found {
        rule: Rule::Repeated,
        target: None,
        message: Box::new(move |time| {
            format!(
                "{} ran again with nothing changed since the same command was green, which took {time}",
                count(n, "command")
            )
        }),
        evidence: match chose {
            0 => "all of them ran whole targets, so a kept pass could have answered".to_owned(),
            _ => format!(
                "{chose} of them chose some of the cases, and such a pass is not kept for the next run"
            ),
        },
        sure: Sure::Likely,
        why: UNCHANGED.to_owned(),
        next: Next::Run(id(last)),
        claims,
    })
}

/// The kind of target whose reused passes the records name.
const TEST: &str = "test";

/// The tests that ran whole and green again and again and never answered from a pass.
fn never_reused<'a>(runs: &[&'a Command], known: &[Stated<'a>]) -> Vec<Found<'a>> {
    let reused: HashSet<&str> = (runs.iter())
        .flat_map(|run| run.reused.iter().map(|r| r.target.as_str()))
        .collect();
    let is_it = |run: &Command, t: &&TargetCost| t.kind == TEST && is_whole_and_green(run, t);
    let mut ran: BTreeMap<&str, usize> = BTreeMap::new();
    for run in runs {
        for target in run.targets.iter().filter(|t| is_it(run, t)) {
            *ran.entry(&target.target).or_default() += 1;
        }
    }
    ran.retain(|target, times| *times >= FEW && !reused.contains(target));
    let mut green = HashSet::new();
    let mut again: BTreeMap<&str, Vec<Claim<'a>>> = BTreeMap::new();
    for (run, state) in known {
        for target in run.targets.iter().filter(|t| is_it(run, t)) {
            let new = green.insert((*state, &target.target));
            if !new && ran.contains_key(target.target.as_str()) {
                again.entry(&target.target).or_default().push(Claim {
                    run,
                    part: Part::PastTheWait,
                    time: target.wall,
                });
            }
        }
    }
    let found = |(target, claims): (&'a str, Vec<Claim<'a>>)| {
        let (n, last) = (claims.len(), claims.last()?.run);
        Some(Found {
            rule: Rule::NeverReused,
            target: Some(target.to_owned()),
            message: Box::new(move |time| {
                format!(
                    "{target} never reused a pass, and ran {} for {time} with nothing changed since it was green",
                    count(n, "time")
                )
            }),
            evidence: format!("it ran whole and green {}", count(ran[target], "time")),
            sure: Sure::Likely,
            why: format!("{UNCHANGED}. The records do not say why it ran again"),
            next: Next::Why {
                target: target.to_owned(),
                run: id(last),
            },
            claims,
        })
    };
    again.into_iter().filter_map(found).collect()
}

/// How often a target was green in one state with the same choice of cases, and its red runs.
#[derive(Default)]
struct Both<'a> {
    green: usize,
    red: Vec<&'a Command>,
}

fn red_and_green<'a>(known: &[Stated<'a>]) -> Vec<Found<'a>> {
    let mut states: HashMap<_, Both<'a>> = HashMap::new();
    for (run, state) in known {
        for target in &run.targets {
            let name = (target.kind.as_str(), target.target.as_str());
            let both = states.entry((name, *state, &run.filter)).or_default();
            match target.status.as_str() {
                outcome::PASSED => both.green += 1,
                outcome::FAILED => both.red.push(run),
                _ => {}
            }
        }
    }
    let mut targets: BTreeMap<_, Vec<&'a Command>> = BTreeMap::new();
    for ((name, _, _), both) in states {
        if both.green > 0 && !both.red.is_empty() {
            targets.entry(name).or_default().extend(both.red);
        }
    }
    let found = |((_, target), mut red): ((&str, &'a str), Vec<&'a Command>)| {
        red.sort_by_key(|run| run.started_ms);
        let claims: Vec<Claim<'a>> = red.iter().filter_map(|run| past_the_wait(run)).collect();
        let (n, last) = (claims.len(), claims.last()?.run);
        Some(Found {
            rule: Rule::RedAndGreen,
            target: Some(target.to_owned()),
            message: Box::new(move |time| {
                format!(
                    "{target} was red and green with nothing changed, and its {} took {time}",
                    count(n, "red run")
                )
            }),
            evidence: most_red(target, &red),
            sure: Sure::Likely,
            why: format!(
                "{UNCHANGED}. A file that git ignores, or how busy the machine was, can be the difference"
            ),
            next: Next::Run(id(last)),
            claims,
        })
    };
    targets.into_iter().filter_map(found).collect()
}

/// The case that was red in the most of these runs.
fn most_red(target: &str, red: &[&Command]) -> String {
    let mut cases: BTreeMap<&str, usize> = BTreeMap::new();
    for run in red {
        let failed = run.failures.iter().filter(|f| f.cause.target == target);
        let failed: HashSet<&str> = failed.map(|f| f.case_id.as_str()).collect();
        for case in failed.into_iter().filter(|case| !case.is_empty()) {
            *cases.entry(case).or_default() += 1;
        }
    }
    let differ = count(cases.len(), "case");
    // Of several the first by name.
    match cases.into_iter().rev().max_by_key(|(_, runs)| *runs) {
        Some((case, runs)) => format!(
            "{differ} failed in them, the most often {case}, {}",
            count(runs, "time")
        ),
        None => "the records name no case".to_owned(),
    }
}
