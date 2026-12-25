//! What leads from a change to each target: one table that the key of a target asks, so that it
//! holds every file whose change selects the target's work.
//!
//! The routes are the units whose selection runs the work: the target itself, each boundary that it
//! follows, and the parts of a `parts` target. The kinds are what can select a unit: boundaries,
//! `reads`, `rewrites`, and the inputs of its steps and resources. [`led`] takes a [`Target`] apart
//! by name, so a new kind does not compile until it has a place here.

use crate::select::model::{Model, Pattern, Target};
use crate::select::reach::reach;
use std::collections::{BTreeMap, BTreeSet};

/// What can select the work of one target, by kind.
#[derive(Debug, Default)]
pub struct Led {
    /// The rules, by their index, whose boundaries lead to it.
    /// [`deciding_rules`](super::deciding_rules) says which rules take a path.
    pub rules: BTreeSet<usize>,
    /// What it reads.
    pub reads: Vec<Pattern>,
    /// What it writes again during a run.
    pub rewrites: Vec<Pattern>,
    /// What selects it through a part of it: what the part reads or writes again, and what its steps
    /// and resources are made from.
    pub beside: Vec<Pattern>,
    /// What its own steps and resources are made from. Each of them holds the content of its
    /// files, so a key asks for these files nowhere else.
    pub held: Vec<Pattern>,
}

impl Led {
    /// What it reads or writes again, itself or through another unit. A file that Git ignores
    /// counts by one of these too.
    pub fn named(&self) -> impl Iterator<Item = &Pattern> {
        self.reads.iter().chain(&self.beside).chain(&self.rewrites)
    }

    /// Every glob whose files the target counts by its own declarations.
    pub fn globs(&self) -> impl Iterator<Item = &Pattern> {
        self.named().chain(&self.held)
    }

    /// Whether both read alike, wherever their globs stand in the config.
    fn alike(&self, other: &Self) -> bool {
        let Self {
            rules,
            reads,
            rewrites,
            beside,
            held,
        } = self;
        let globs = [
            (reads, &other.reads),
            (rewrites, &other.rewrites),
            (beside, &other.beside),
            (held, &other.held),
        ];
        let same = |(own, others): &(&Vec<Pattern>, &Vec<Pattern>)| {
            let mut pairs = own.iter().zip(others.iter());
            own.len() == others.len() && pairs.all(|(own, other)| own.glob == other.glob)
        };
        *rules == other.rules && globs.iter().all(same)
    }
}

/// What leads to a `parts` target. A file that some of its parts count by their own declarations
/// counts for those alone. One that none of them counts counts for each of them, because only the
/// word of the `parts` target is left.
#[derive(Debug)]
pub struct Suite {
    pub parts: Vec<String>,
    /// The rules that lead to it and to none of its parts.
    pub rules: BTreeSet<usize>,
    /// What it reads or writes again, without the globs by which a part counts ignored files too.
    pub reads: Vec<Pattern>,
    /// Those of its reads that it writes again. Its parts are what runs, so one of them does.
    pub rewrites: Vec<Pattern>,
    /// The rules that lead to a part.
    pub held_rules: BTreeSet<usize>,
    /// The globs of the parts.
    pub held: Vec<Pattern>,
}

impl Suite {
    /// Whether it runs `target` as a part.
    pub fn runs(&self, target: &str) -> bool {
        self.parts.iter().any(|part| part == target)
    }
}

/// The table of a config, also for the targets that only run when they are named.
#[derive(Debug, Default)]
pub struct Leads {
    led: BTreeMap<String, Led>,
    /// The `parts` targets that something leads to beside what leads to their parts.
    suites: Vec<Suite>,
}

impl Leads {
    pub(super) fn of(model: &Model) -> Self {
        let mut rules = BTreeMap::<String, BTreeSet<usize>>::new();
        for (index, rule) in model.rules.iter().enumerate() {
            for name in reach(model, &rule.boundary).names() {
                rules.entry(name.to_owned()).or_default().insert(index);
            }
        }
        let names = model.targets.keys();
        let led: BTreeMap<_, _> = names
            .map(|name| (name.clone(), led(model, &rules, name)))
            .collect();
        let suites = model.parts.iter();
        let suites = suites.map(|(name, parts)| suite(&led, name, parts));
        let any = |suite: &Suite| !(suite.rules.is_empty() && suite.reads.is_empty());
        Self {
            suites: suites.filter(any).collect(),
            led,
        }
    }

    /// What leads to `target`, or nothing for a name that is no target.
    pub fn to(&self, target: &str) -> Option<&Led> {
        self.led.get(target)
    }

    /// Whether the same leads to both targets. A name that is no target is like no other.
    pub fn alike(&self, one: &str, other: &str) -> bool {
        let mut suites = self.suites.iter();
        let led = self.to(one).zip(self.to(other));
        led.is_some_and(|(own, others)| own.alike(others))
            && suites.all(|suite| suite.runs(one) == suite.runs(other))
    }

    /// The `parts` targets that something leads to beside what leads to their parts.
    pub fn suites(&self) -> &[Suite] {
        &self.suites
    }
}

/// The names whose selection selects `unit`: itself, the parts it runs, and what it follows.
fn picks(model: &Model, unit: &str) -> BTreeSet<String> {
    closed(unit, |name, found| {
        found.extend(model.parts.get(name).into_iter().flatten().cloned());
        let follows = model.targets.get(name).into_iter().flat_map(|t| &t.follows);
        found.extend(follows.map(|follow| follow.name.clone()));
    })
}

/// `from` and every name that `next` finds from one that was found.
fn closed(from: &str, next: impl Fn(&str, &mut Vec<String>)) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut pending = vec![from.to_owned()];
    while let Some(name) = pending.pop() {
        if !found.contains(&name) {
            next(&name, &mut pending);
            found.insert(name);
        }
    }
    found
}

fn led(model: &Model, rules: &BTreeMap<String, BTreeSet<usize>>, target: &str) -> Led {
    let mut led = Led::default();
    for name in picks(model, target) {
        led.rules.extend(rules.get(&name).into_iter().flatten());
        // A boundary is selected by its paths alone.
        let Some(at) = model.targets.get(&name) else {
            continue;
        };
        let Target {
            reads,
            rewrites,
            made_from,
            // The names here are found by it.
            follows: _,
            // What runs a target, and what says so, selects nothing by a path.
            rung: _,
            selection: _,
            description: _,
            source: _,
        } = at;
        let made_from = made_from.iter().cloned();
        if name == target {
            led.reads.extend(reads.iter().cloned());
            led.rewrites.extend(rewrites.iter().cloned());
            led.held.extend(made_from);
        } else {
            let read = reads.iter().chain(rewrites).cloned();
            led.beside.extend(read.chain(made_from));
        }
    }
    led
}

fn suite(led: &BTreeMap<String, Led>, name: &str, parts: &[String]) -> Suite {
    let held = || parts.iter().filter_map(|part| led.get(part));
    let held_rules: BTreeSet<usize> = held().flat_map(|part| part.rules.clone()).collect();
    let of = &led[name];
    Suite {
        parts: parts.to_vec(),
        rules: of.rules.difference(&held_rules).copied().collect(),
        reads: beside(of.named(), held().flat_map(Led::globs)),
        rewrites: beside(of.rewrites.iter(), held().flat_map(Led::globs)),
        held_rules,
        held: held().flat_map(Led::globs).cloned().collect(),
    }
}

/// Those of `globs` that none of `others` repeats.
fn beside<'p>(
    globs: impl Iterator<Item = &'p Pattern>,
    others: impl Iterator<Item = &'p Pattern>,
) -> Vec<Pattern> {
    let others: BTreeSet<&str> = others.map(|glob| glob.glob.as_str()).collect();
    let beside = globs.filter(|glob| !others.contains(glob.glob.as_str()));
    beside.cloned().collect()
}
