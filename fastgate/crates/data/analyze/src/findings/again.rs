//! Work done again in the same state: a green command repeated, a test that never reuses its pass,
//! and a target that is red one time and green the next.
//!
//! Two runs are in the same state when they are the same command in the same worktree at the same
//! commit, with the same version of fastgate, and the newest uncommitted file was saved at the same
//! moment. That does not prove that nothing changed: nobody recorded a file that was reverted or
//! deleted. So each finding says what is the same, and not that nothing changed. A run that does
//! not say one of these is left out.

use super::{About, Claim, Found, Next, Part, Rule, Sure, count, id};
use crate::compare::{FEW, is_whole_and_green};
use crate::numbers::past_wait;
use crate::story::alone_at_the_end;
use fastgate_analytics::commands::{Command, TargetCost};
use fastgate_analytics::outcome;
use std::collections::{BTreeMap, HashMap, HashSet};

/// What the records do not say of two runs in one state.
const NOT_SAID: &str = "The records do not say whether a file was reverted or deleted in between, or whether an ignored file or the environment changed";

/// What a run ran on, and what it was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct State<'a> {
    worktree: &'a str,
    commit: &'a str,
    saved_ms: i64,
    fastgate: &'a str,
    command: &'a str,
    args: &'a [String],
    filter: Option<&'a str>,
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
            command: &run.command,
            args: run.args.as_deref()?,
            filter: run.filter.as_deref(),
        })
    }

    /// Whether the run was to reuse no pass, so that it did not is no loss.
    fn wants_a_new_run(&self) -> bool {
        self.args.iter().any(|word| word == "--no-cache")
    }
}

type Stated<'a> = (&'a Command, State<'a>);

pub(super) fn found<'a>(runs: &[&'a Command]) -> Vec<Found<'a>> {
    let known = stated(runs);
    let mut found = never_reused(runs, &known);
    found.extend(repeated(&known));
    found.extend(red_and_green(&known));
    found
}

fn stated<'a>(runs: &[&'a Command]) -> Vec<Stated<'a>> {
    let known = |run: &&'a Command| Some((*run, State::of(run)?));
    runs.iter().filter_map(known).collect()
}

/// The green commands that had been green in the same state.
fn repeated<'a>(known: &[Stated<'a>]) -> Option<Found<'a>> {
    let mut green = HashSet::new();
    let mut claims = Vec::new();
    for (run, state) in known {
        // One that ran no target answered from its passes.
        let ran = run.result() == outcome::PASSED && !run.targets.is_empty();
        if ran && !state.wants_a_new_run() && !green.insert(*state) {
            claims.extend(past_wait(run).map(|time| Claim {
                run,
                part: Part::PastTheWait,
                time,
            }));
        }
    }
    let last = claims.last()?.run;
    let chose = claims.iter().filter(|c| c.run.filter.is_some()).count();
    let n = claims.len();
    Some(Found {
        rule: Rule::Repeated,
        about: None,
        message: Box::new(move |time| {
            format!(
                "{} ran again after the same command was green at the same commit, with no newer uncommitted file, which took {time}",
                count(n, "command")
            )
        }),
        evidence: match chose {
            0 => "all of them ran whole targets".to_owned(),
            _ => format!(
                "{chose} of them chose some of the cases, and such a pass is not kept for the next run"
            ),
        },
        sure: Sure::Likely,
        why: format!("{NOT_SAID}. A command with --no-cache does not count"),
        next: Next::Run(id(last)),
        claims,
    })
}

/// The kind of target whose reused passes the records name.
const TEST: &str = "test";

/// The time the target ran alone at the end of the run. `None` when it did not, or nobody knows.
fn at_the_end<'a>(run: &'a Command, about: About<'_>) -> Option<Claim<'a>> {
    let (last, time) = alone_at_the_end(run)?;
    (About::of(last) == about && !time.is_zero()).then_some(Claim {
        run,
        part: Part::PastTheWait,
        time,
    })
}

/// The tests that ran whole and green again and again and never answered from a pass.
fn never_reused<'a>(runs: &[&'a Command], known: &[Stated<'a>]) -> Vec<Found<'a>> {
    let reused: HashSet<&str> = (runs.iter())
        .flat_map(|run| run.reused.iter().map(|r| r.target.as_str()))
        .collect();
    let is_it = |run: &Command, t: &&TargetCost| {
        t.kind == TEST && is_whole_and_green(run, t) && !reused.contains(t.target.as_str())
    };
    let known = known.iter().filter(|(_, state)| !state.wants_a_new_run());
    let mut green = HashSet::new();
    let mut ran: BTreeMap<&'a str, (usize, Vec<Claim<'a>>)> = BTreeMap::new();
    for (run, state) in known {
        for target in run.targets.iter().filter(|t| is_it(run, t)) {
            let (times, again) = ran.entry(&target.target).or_default();
            *times += 1;
            if !green.insert((*state, &target.target)) {
                again.extend(at_the_end(run, About::of(target)));
            }
        }
    }
    let found = |(target, (times, claims)): (&'a str, (usize, Vec<Claim<'a>>))| {
        let (n, last) = (claims.len(), claims.last()?.run);
        (times >= FEW).then(|| Found {
            rule: Rule::NeverReused,
            about: Some(About { kind: TEST, target }),
            message: Box::new(move |time| {
                format!(
                    "{target} reused no pass, and set the end of {} in which it ran again after it was green: {time} in which nothing else still ran",
                    count(n, "run")
                )
            }),
            evidence: format!(
                "it ran whole and green {}. It ran again for the same command at the same commit, with no newer uncommitted file",
                count(times, "time")
            ),
            sure: Sure::Likely,
            why: format!("the records do not say why it ran again. {NOT_SAID}"),
            next: Next::Why {
                target: target.to_owned(),
                run: id(last),
            },
            claims,
        })
    };
    ran.into_iter().filter_map(found).collect()
}

/// How often a target was green in one state, and its red runs.
#[derive(Default)]
pub(crate) struct Both<'a> {
    pub(crate) green: usize,
    pub(crate) red: Vec<&'a Command>,
}

/// A target, by its kind and its name, with each state in which it was red and green.
pub(crate) type InBoth<'a> = ((&'a str, &'a str), Vec<Both<'a>>);

/// Each target of these runs that was red and green in one state, and how many of the runs do not
/// say in what state they ran.
pub(crate) fn both_ways<'a>(runs: &[&'a Command]) -> (Vec<InBoth<'a>>, usize) {
    let known = stated(runs);
    let targets = both(&known).into_iter();
    let targets = targets.map(|(about, states)| ((about.kind, about.target), states));
    (targets.collect(), runs.len() - known.len())
}

fn both<'a>(known: &[Stated<'a>]) -> BTreeMap<About<'a>, Vec<Both<'a>>> {
    let mut states: HashMap<_, Both<'a>> = HashMap::new();
    for (run, state) in known {
        for target in &run.targets {
            let both = states.entry((About::of(target), *state)).or_default();
            match target.status.as_str() {
                outcome::PASSED => both.green += 1,
                outcome::FAILED => both.red.push(run),
                _ => {}
            }
        }
    }
    let mut targets: BTreeMap<About<'a>, Vec<Both<'a>>> = BTreeMap::new();
    for ((about, _), both) in states {
        if both.green > 0 && !both.red.is_empty() {
            targets.entry(about).or_default().push(both);
        }
    }
    targets
}

fn red_and_green<'a>(known: &[Stated<'a>]) -> Vec<Found<'a>> {
    let found = |(about, states): (About<'a>, Vec<Both<'a>>)| {
        let mut red: Vec<&Command> = states.into_iter().flat_map(|both| both.red).collect();
        red.sort_by_key(|run| run.started_ms);
        let ends = red.iter().filter_map(|run| at_the_end(run, about));
        let claims: Vec<Claim<'a>> = ends.collect();
        let (n, last) = (claims.len(), claims.last()?.run);
        let all = count(red.len(), "red run");
        Some(Found {
            rule: Rule::RedAndGreen,
            about: Some(about),
            message: Box::new(move |time| {
                format!(
                    "{about} was red and green for the same command at the same commit, with no newer uncommitted file. It set the end of {n} of its {all}: {time} in which nothing else still ran"
                )
            }),
            evidence: most_red(about.target, &red),
            sure: Sure::Likely,
            why: format!("{NOT_SAID}. How busy the machine was can be the difference too"),
            next: Next::Run(id(last)),
            claims,
        })
    };
    both(known).into_iter().filter_map(found).collect()
}

/// How many cases of the target were red in these runs, and the one that was in the most of them.
pub(crate) fn red_cases<'a>(
    target: &str,
    red: &[&'a Command],
) -> (usize, Option<(&'a str, usize)>) {
    let mut cases: BTreeMap<&str, usize> = BTreeMap::new();
    for run in red {
        let failed = run.failures.iter().filter(|f| f.cause.target == target);
        let failed: HashSet<&str> = failed.map(|f| f.case_id.as_str()).collect();
        for case in failed.into_iter().filter(|case| !case.is_empty()) {
            *cases.entry(case).or_default() += 1;
        }
    }
    let differ = cases.len();
    // Of several the first by name.
    let most = cases.into_iter().rev().max_by_key(|(_, runs)| *runs);
    (differ, most)
}

fn most_red(target: &str, red: &[&Command]) -> String {
    let (cases, most) = red_cases(target, red);
    match most {
        Some((case, runs)) => format!(
            "{} failed in them, the most often {case}, {}",
            count(cases, "case"),
            count(runs, "time")
        ),
        None => "the records name no case".to_owned(),
    }
}
