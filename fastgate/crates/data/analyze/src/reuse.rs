//! What earlier passes answered of the test targets and of the units of the other steps, why
//! the others ran, and what the runs that chose some of the cases repeated.

use crate::findings::repeats;
use crate::findings::unopened::{self, UnopenedCause};
use crate::numbers::{Time, core_time, own_time};
use fastgate_analytics::commands::{Command, TargetCost, UnitCost, WhyRan};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::time::Duration;

/// The kind of a target that runs tests.
const TEST: &str = "test";
/// The steps that always have units, so a run with one that names none is one that does not say.
const WITH_UNITS: [&str; 2] = ["lint", "typecheck"];
/// How many names a reason lists.
const NAMES: usize = 3;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reuse {
    /// How often an earlier pass answered, and how long the targets and units took there.
    pub reused: usize,
    pub saved: Time,
    /// The test targets and the units that ran.
    pub ran: Runs,
    /// Why they ran, the reason with the most time first.
    pub reasons: Vec<Reason>,
    pub chosen: Chosen,
    /// The runs that do not say what became of the units of their lint and typecheck, as those of
    /// a fastgate before 0.7.1. Their units are in no number here.
    pub runs_unstated: usize,
    /// The targets and units that ran the longest, first.
    pub targets: Vec<ReusedOf>,
    /// How many there are, listed or not.
    pub targets_in_all: usize,
    /// Recipes proven to have triggered reruns on files that the groups never opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unopened_recipes: Vec<UnopenedCause>,
}

/// How often targets and units ran and what that took.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Runs {
    pub times: usize,
    /// Without what is known of the waits for others. Those of one run work side by side, so this
    /// is more than the runs took.
    pub time: Time,
    /// The processor time, which is what a pass would have saved the machine. fastgate does not
    /// measure that of a unit.
    pub core: Time,
}

/// One reason, with all the runs of targets and units that give it.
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

/// The runs that chose some of the cases and started something. Before fastgate 0.7.1 no pass
/// answered for such a run and it left none.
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

/// One test target, or one unit of another step, of one project.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReusedOf {
    pub project: String,
    /// `test`, or the unit's step: `lint`, `typecheck` or `check`.
    pub kind: String,
    pub target: String,
    pub reused: usize,
    #[serde(flatten)]
    pub ran: Runs,
    /// The reason with the most time first.
    pub reasons: Vec<Reason>,
}

/// What `runs`, oldest first, say of the test target `only`, or of every one and of the units of the
/// other steps too, with at most `top` rows in a list.
pub fn reuse(runs: &[&Command], only: Option<&str>, top: usize) -> Reuse {
    let asked = |target: &str| only.is_none_or(|only| only == target);
    let mut whole = Of::default();
    let mut targets: BTreeMap<(&str, &str, &str), Of> = BTreeMap::new();
    let mut saved = Time::default();
    let mut runs_unstated = 0;
    for run in runs {
        let units = run.units.iter().filter(|_| only.is_none());
        let passes = run.reused.iter().filter(|pass| asked(&pass.target));
        let passes = passes.map(|pass| (TEST, &pass.target, pass.saved));
        let answered = units.clone().filter(|unit| unit.reused);
        let answered = answered.map(|unit| (unit.step.as_str(), &unit.unit, unit.time));
        for (kind, name, time) in passes.chain(answered) {
            saved.add(time);
            whole.reused += 1;
            let of = targets.entry((&run.project, kind, name)).or_default();
            of.reused += 1;
        }
        let ran = |t: &&TargetCost| t.kind == TEST && !t.wall.is_zero() && asked(&t.target);
        let ran = run.targets.iter().filter(ran);
        let ran = ran.map(|target| (TEST, &target.target, One::target(run, target)));
        let units = units.filter_map(|unit| Some((&*unit.step, &unit.unit, One::unit(run, unit)?)));
        for (kind, name, one) in ran.chain(units) {
            whole.add(&one);
            let of = targets.entry((&run.project, kind, name)).or_default();
            of.add(&one);
        }
        runs_unstated += usize::from(only.is_none() && hides_its_units(run));
    }
    let mut targets: Vec<ReusedOf> = (targets.into_iter())
        .map(|((project, kind, target), of)| ReusedOf {
            project: project.to_owned(),
            kind: kind.to_owned(),
            target: target.to_owned(),
            reused: of.reused,
            ran: of.ran,
            reasons: of.reasons(),
        })
        .collect();
    targets.sort_by_key(|of| Reverse(of.ran.time.total()));
    let targets_in_all = targets.len();
    targets.truncate(top);
    let mut unopened_recipes = unopened::causes(runs);
    if let Some(only) = only {
        unopened_recipes.retain(|c| c.targets.iter().any(|t| t.target == only));
    }
    Reuse {
        reused: whole.reused,
        saved,
        ran: whole.ran,
        reasons: whole.reasons(),
        chosen: chosen(runs),
        runs_unstated,
        targets,
        targets_in_all,
        unopened_recipes,
    }
}

fn hides_its_units(run: &Command) -> bool {
    let has = |t: &TargetCost| WITH_UNITS.contains(&t.kind.as_str()) && !t.wall.is_zero();
    run.units.is_empty() && run.targets.iter().any(has)
}

fn chosen(runs: &[&Command]) -> Chosen {
    let chose = |run: &&&Command| run.filter.is_some() && !run.targets.is_empty();
    let runs: Vec<&Command> = runs.iter().filter(chose).copied().collect();
    let time = |runs: &[&Command]| Time::of(runs.iter().map(|run| run.past_wait()));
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

/// One run of a target or a unit.
struct One {
    time: Option<Duration>,
    core: Option<Duration>,
    why: Option<WhyRan>,
}

impl One {
    fn target(run: &Command, target: &TargetCost) -> Self {
        Self {
            time: Some(own_time(target)),
            core: core_time(target),
            why: run.why_ran(target),
        }
    }

    /// `None` for one that a pass answered, or that never started.
    fn unit(run: &Command, unit: &UnitCost) -> Option<Self> {
        Some(Self {
            time: Some(unit.time.filter(|_| !unit.reused)?),
            core: None,
            why: run.why_unit_ran(unit),
        })
    }
}

/// Some runs of targets and units, by their reason.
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
    fn add(&mut self, one: &One) {
        self.ran.add(one);
        let why = one.why.clone();
        let (key, name) = why.map(|why| ((why.why, why.changed), why.name)).unzip();
        let found = self.reasons.entry(key).or_default();
        found.ran.add(one);
        if let Some(name) = name.flatten() {
            let variable = match name.starts_with(WhyRan::PATH_FOLDER) {
                true => "PATH".to_owned(),
                false => name,
            };
            *found.names.entry(variable).or_default() += 1;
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
    fn add(&mut self, one: &One) {
        self.times += 1;
        self.time.add(one.time);
        self.core.add(one.core);
    }
}

/// The names met the most often, at most three.
pub(crate) fn most(names: BTreeMap<String, usize>) -> Vec<Named> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_by_key(|(_, times)| Reverse(*times));
    let names = names.into_iter().take(NAMES);
    names.map(|(name, times)| Named { name, times }).collect()
}
