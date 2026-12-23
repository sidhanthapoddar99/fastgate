//! What the earlier passes of the tests answered, why the others ran, and what the runs that chose
//! some of the cases repeated.
//!
//! Only tests count: the records do not name the passes that lint, typecheck and check reused.

use crate::findings::repeats;
use crate::numbers::{Time, core_time, own_time, past_wait};
use fastgate_analytics::commands::{Command, TargetCost, WhyRan};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// The kind of target that this is about.
const TEST: &str = "test";
/// How many names a reason lists.
const NAMES: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reuse {
    /// How often an earlier pass answered for a target, and how long the targets took there.
    pub reused: usize,
    pub saved: Time,
    /// The targets that ran.
    pub ran: Runs,
    /// Why they ran, the reason with the most time first.
    pub reasons: Vec<Reason>,
    pub chosen: Chosen,
    /// The targets that ran the longest, first.
    pub targets: Vec<ReusedOf>,
    /// How many targets there are, listed or not.
    pub targets_in_all: usize,
}

/// How often targets ran and what that took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Runs {
    pub times: usize,
    /// Without what is known of the waits for others. Those of one run work side by side, so this
    /// is more than the runs took.
    pub time: Time,
    /// The processor time, which is what a pass would have saved the machine.
    pub core: Time,
}

/// One reason, with all the runs of targets that give it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reason {
    /// `None`: the run did not record it, as one of a fastgate before 0.7.1.
    pub why: Option<String>,
    /// The parts that were different.
    pub changed: Vec<String>,
    #[serde(flatten)]
    pub ran: Runs,
    /// The names the runs gave the most often, at most three.
    pub names: Vec<Named>,
}

impl Reason {
    /// The reason as a sentence says it. `None` when it is not known.
    pub fn said(&self) -> Option<String> {
        let why = WhyRan {
            why: self.why.clone()?,
            changed: self.changed.clone(),
            name: None,
        };
        Some(why.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub name: String,
    pub times: usize,
}

/// The runs that chose some of the cases. No pass answers for such a run and it leaves none, so
/// this is a choice of who started it and no fault.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Chosen {
    pub runs: usize,
    /// From the end of the wait in line to the verdict.
    pub time: Time,
    /// Those that ran again after the same command was green in the same state.
    pub repeated: Repeats,
    /// Those that do not say in what state they ran, so whether they repeated one is not known.
    pub unstated: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Repeats {
    pub runs: usize,
    pub time: Time,
}

/// One target of one project.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReusedOf {
    pub project: String,
    pub target: String,
    pub reused: usize,
    #[serde(flatten)]
    pub ran: Runs,
    /// The reason with the most time first.
    pub reasons: Vec<Reason>,
}

/// What `runs`, oldest first, say of the target `only`, or of every one, with at most `top` rows in
/// a list.
pub fn reuse(runs: &[&Command], only: Option<&str>, top: usize) -> Reuse {
    let asked = |target: &str| only.is_none_or(|only| only == target);
    let mut whole = Of::default();
    let mut targets: BTreeMap<(&str, &str), Of> = BTreeMap::new();
    let mut saved = Time::default();
    for run in runs {
        for pass in run.reused.iter().filter(|pass| asked(&pass.target)) {
            saved.add(pass.saved);
            whole.reused += 1;
            let of = targets.entry((&run.project, &pass.target)).or_default();
            of.reused += 1;
        }
        let ran = |t: &&TargetCost| t.kind == TEST && !t.wall.is_zero() && asked(&t.target);
        for target in run.targets.iter().filter(ran) {
            let why = run.why_ran(target);
            whole.add(target, why.clone());
            let of = targets.entry((&run.project, &target.target)).or_default();
            of.add(target, why);
        }
    }
    let mut targets: Vec<ReusedOf> = (targets.into_iter())
        .map(|((project, target), of)| ReusedOf {
            project: project.to_owned(),
            target: target.to_owned(),
            reused: of.reused,
            ran: of.ran,
            reasons: of.reasons(),
        })
        .collect();
    targets.sort_by_key(|of| Reverse(of.ran.time.total()));
    let targets_in_all = targets.len();
    targets.truncate(top);
    Reuse {
        reused: whole.reused,
        saved,
        ran: whole.ran,
        reasons: whole.reasons(),
        chosen: chosen(runs),
        targets,
        targets_in_all,
    }
}

fn chosen(runs: &[&Command]) -> Chosen {
    let chose = |run: &&&Command| run.filter.is_some() && !run.targets.is_empty();
    let runs: Vec<&Command> = runs.iter().filter(chose).copied().collect();
    let time = |runs: &[&Command]| Time::of(runs.iter().map(|run| past_wait(run)));
    let (again, unstated) = repeats(&runs);
    Chosen {
        runs: runs.len(),
        time: time(&runs),
        repeated: Repeats {
            runs: again.len(),
            time: time(&again),
        },
        unstated,
    }
}

/// Some runs of targets, by their reason.
#[derive(Default)]
struct Of {
    reused: usize,
    ran: Runs,
    reasons: BTreeMap<Option<(String, Vec<String>)>, Found>,
}

#[derive(Default)]
struct Found {
    ran: Runs,
    names: BTreeMap<String, usize>,
}

impl Of {
    fn add(&mut self, target: &TargetCost, why: Option<WhyRan>) {
        self.ran.add(target);
        let (key, name) = why.map(|why| ((why.why, why.changed), why.name)).unzip();
        let found = self.reasons.entry(key).or_default();
        found.ran.add(target);
        if let Some(name) = name.flatten() {
            *found.names.entry(name).or_default() += 1;
        }
    }

    fn reasons(self) -> Vec<Reason> {
        let mut reasons: Vec<Reason> = (self.reasons.into_iter())
            .map(|(key, found)| {
                let (why, changed) = key.unzip();
                Reason {
                    why,
                    changed: changed.unwrap_or_default(),
                    ran: found.ran,
                    names: most(found.names),
                }
            })
            .collect();
        reasons.sort_by_key(|reason| Reverse(reason.ran.time.total()));
        reasons
    }
}

impl Runs {
    fn add(&mut self, target: &TargetCost) {
        self.times += 1;
        self.time.add(Some(own_time(target)));
        self.core.add(core_time(target));
    }
}

fn most(names: BTreeMap<String, usize>) -> Vec<Named> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_by_key(|(_, times)| Reverse(*times));
    let names = names.into_iter().take(NAMES);
    names.map(|(name, times)| Named { name, times }).collect()
}
