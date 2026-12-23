//! What leads from a change to each target: one table that the key of a target asks, so that it
//! holds every file whose change selects the target's work.
//!
//! The routes are the units whose selection runs the work: the target itself, each unit it covers,
//! each name that one of them follows, and the parts of a `parts` target. The kinds are what can
//! select a unit: rules and boundaries, `reads`, `rewrites`, the inputs of its steps and resources,
//! and the paths of its test database. [`led`] takes a [`Target`] apart by name, so a new kind does
//! not compile until it has a place here.

use crate::select::model::{DatabasePaths, Model, Pattern, RuleAction, Target};
use crate::select::reach::reach;
use std::collections::{BTreeMap, BTreeSet};

/// What can select the work of one target, by kind.
#[derive(Debug, Default)]
pub struct Led {
    /// The rules, by their index, that lead to it: a `[[rule]]`, or a boundary.
    /// [`deciding_rules`](super::deciding_rules) says which rules take a path.
    pub rules: BTreeSet<usize>,
    /// What it reads, and what each unit it covers reads.
    pub reads: Vec<Pattern>,
    /// What they write again during a run.
    pub rewrites: Vec<Pattern>,
    /// What selects it through another unit: what a name they follow reads or writes again, and
    /// what the steps and the resources of the others are made from.
    pub beside: Vec<Pattern>,
    /// The paths of the databases of the others. Only a file that Git lists selects by one.
    pub listed: Vec<Pattern>,
    /// What its own steps, resources and database are made from. Each of them holds the content
    /// of its files, so a key asks for these files nowhere else.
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
        self.named().chain(&self.held).chain(&self.listed)
    }

    /// Whether both read alike, wherever their globs stand in the config.
    fn alike(&self, other: &Self) -> bool {
        let Self {
            rules,
            reads,
            rewrites,
            beside,
            listed,
            held,
        } = self;
        let globs = [
            (reads, &other.reads),
            (rewrites, &other.rewrites),
            (beside, &other.beside),
            (listed, &other.listed),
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
    /// What it or a unit it covers reads or writes again, without the globs by which a part counts
    /// ignored files too.
    pub reads: Vec<Pattern>,
    /// The paths of the databases of the units it covers, without those that stand at a part.
    pub listed: Vec<Pattern>,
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
    covers: BTreeMap<String, BTreeSet<String>>,
    /// The `parts` targets that something leads to beside what leads to their parts.
    suites: Vec<Suite>,
}

impl Leads {
    pub(super) fn of(model: &Model) -> Self {
        let mut rules = BTreeMap::<String, BTreeSet<usize>>::new();
        for (index, rule) in model.rules.iter().enumerate() {
            if let RuleAction::Owner(owner) = &rule.action {
                for name in reach(model, owner).names() {
                    rules.entry(name).or_default().insert(index);
                }
            }
        }
        let names = || model.targets.keys();
        let covers: BTreeMap<_, _> = names()
            .map(|name| (name.clone(), covered(model, name)))
            .collect();
        let led: BTreeMap<_, _> = names()
            .map(|name| (name.clone(), led(model, &rules, name, &covers[name])))
            .collect();
        let suites = model.parts.iter();
        let suites = suites.map(|(name, parts)| suite(&led, name, parts));
        let any = |suite: &Suite| {
            !(suite.rules.is_empty() && suite.reads.is_empty() && suite.listed.is_empty())
        };
        Self {
            suites: suites.filter(any).collect(),
            covers,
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

    /// The paths of the databases that lead to `target` through another unit or a `parts` target.
    pub fn listed<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        let own = self.to(target).into_iter().flat_map(|led| &led.listed);
        let suites = self.suites.iter().filter(move |suite| suite.runs(target));
        let paths = own.chain(suites.flat_map(|suite| &suite.listed));
        paths.map(|glob| glob.glob.as_str())
    }

    /// The target and each unit it runs the work of, through every step of `covered-by`.
    pub fn covers(&self, target: &str) -> Option<&BTreeSet<String>> {
        self.covers.get(target)
    }

    /// The `parts` targets that something leads to beside what leads to their parts.
    pub fn suites(&self) -> &[Suite] {
        &self.suites
    }
}

/// `target` and each unit it covers, through every step of `covered-by`.
fn covered(model: &Model, target: &str) -> BTreeSet<String> {
    closed(target, |unit, found| {
        let by = |t: &Target| t.covered_by.iter().any(|by| by.name == unit);
        let covered = model.targets.iter().filter(|(_, t)| by(t));
        found.extend(covered.map(|(name, _)| name.clone()));
    })
}

/// The names whose selection selects `unit`: itself, the parts it runs, and what it follows. Each
/// says whether the way there follows a name.
fn picks(model: &Model, unit: &str) -> BTreeMap<String, bool> {
    let parts = |name: &str| model.parts.get(name).into_iter().flatten().cloned();
    let own = closed(unit, |name, found| found.extend(parts(name)));
    let all = closed(unit, |name, found| {
        found.extend(parts(name));
        let follows = model.targets.get(name).into_iter().flat_map(|t| &t.follows);
        found.extend(follows.map(|follow| follow.name.clone()));
    });
    let all = all.into_iter();
    all.map(|name| (name.clone(), !own.contains(&name)))
        .collect()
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

fn led(
    model: &Model,
    rules: &BTreeMap<String, BTreeSet<usize>>,
    target: &str,
    covers: &BTreeSet<String>,
) -> Led {
    let mut led = Led::default();
    for unit in covers {
        for (name, followed) in picks(model, unit) {
            led.rules.extend(rules.get(&name).into_iter().flatten());
            // A group and `@default` are selected by rules alone.
            let Some(at) = model.targets.get(&name) else {
                continue;
            };
            let Target {
                reads,
                rewrites,
                made_from,
                database,
                // The routes: `reach` follows the first, and the names here are found by the rest.
                reaches: _,
                covered_by: _,
                follows: _,
                // What runs a target, and what says so, selects nothing by a path.
                rung: _,
                selection: _,
                tier: _,
                description: _,
                source: _,
            } = at;
            if name == *unit {
                led.reads.extend(reads.iter().cloned());
                led.rewrites.extend(rewrites.iter().cloned());
            } else {
                led.beside.extend(reads.iter().chain(rewrites).cloned());
            }
            let own = name == target;
            let made_from = made_from.iter().cloned();
            match own {
                true => led.held.extend(made_from),
                false => led.beside.extend(made_from),
            }
            // A path of a database selects the targets on it and no unit that follows them.
            let database = database.as_ref().filter(|_| !followed);
            let paths = database.and_then(|database| model.databases.get(database));
            let paths = paths.into_iter().flat_map(DatabasePaths::patterns);
            match own {
                true => led.held.extend(paths),
                false => led.listed.extend(paths),
            }
        }
    }
    led
}

fn suite(led: &BTreeMap<String, Led>, name: &str, parts: &[String]) -> Suite {
    let held = || parts.iter().filter_map(|part| led.get(part));
    let held_rules: BTreeSet<usize> = held().flat_map(|part| part.rules.clone()).collect();
    let of = &led[name];
    // A part that only lists a file leaves it to all parts where Git ignores it.
    let counted = held().flat_map(|part| part.named().chain(&part.held));
    Suite {
        parts: parts.to_vec(),
        rules: of.rules.difference(&held_rules).copied().collect(),
        reads: beside(of.named(), counted),
        listed: beside(of.listed.iter(), held().flat_map(Led::globs)),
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
