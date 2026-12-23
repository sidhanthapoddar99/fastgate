//! Every kind of path that can select a target, on every route by which the work of one target
//! hangs on another, up to two routes deep. The project is built from the two lists, so a pair
//! that the key or the selection forgets is a red test. An edit selects the targets that a run of
//! all of them starts again, but for one that does the work of another target: that one starts
//! too, because a full run asks it, and the other target's name stands for it in the plan.

use super::whose::{asked, picked};
use crate::common::{Sample, commit, write};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// How the work of one unit hangs on the next.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Route {
    /// It covers the next.
    Covers,
    /// It follows the next, as only a check unit can.
    Follows,
    /// The next runs it as a part.
    PartOf,
    /// It runs the next as a part.
    Runs,
}
use Route::{Covers, Follows, PartOf, Runs};

/// The kinds of path that can select a unit. A database is one too, which needs a server.
const KINDS: [&str; 5] = ["boundary", "rule", "reads", "rewrites", "step"];

/// Every chain that the config allows, for a part runs no parts itself, but for two targets that run
/// one part: each unit here has a step of its own, so a run that asks for both starts the part each
/// time.
fn chains() -> Vec<Vec<Route>> {
    let every = [Covers, Follows, PartOf, Runs];
    let mut chains: Vec<Vec<Route>> = vec![Vec::new()];
    chains.extend(every.map(|route| vec![route]));
    let pairs = every.into_iter().flat_map(|a| every.map(|b| vec![a, b]));
    let never = [[PartOf, PartOf], [Runs, Runs], [Runs, PartOf]];
    chains.extend(pairs.filter(|pair| !never.iter().any(|never| pair == never)));
    chains
}

/// Whether the first unit of what is left of a chain is a check unit: it follows a name, or its
/// work goes with that of one that does.
fn is_check(rest: &[Route]) -> bool {
    match rest {
        [Follows, ..] => true,
        [_, rest @ ..] => is_check(rest),
        [] => false,
    }
}

/// One unit of a chain, by its place there.
struct Unit {
    name: String,
    check: bool,
    /// The places in the chain of the units it runs as parts.
    parts: Vec<usize>,
    part: bool,
    covered_by: Option<usize>,
    follows: Option<usize>,
}

fn units(chain: &[Route]) -> Vec<Unit> {
    let routes: Vec<_> = chain.iter().map(|route| format!("{route:?}-")).collect();
    let routes = routes.concat().to_lowercase();
    let unit = |at: usize| {
        let (before, next) = (at.checked_sub(1).map(|at| chain[at]), chain.get(at));
        let mut parts = Vec::new();
        parts.extend((before == Some(PartOf)).then(|| at - 1));
        parts.extend((next == Some(&Runs)).then_some(at + 1));
        Unit {
            name: format!("{routes}{at}"),
            check: is_check(&chain[at..]),
            parts,
            part: before == Some(Runs) || next == Some(&PartOf),
            covered_by: (before == Some(Covers)).then(|| at - 1),
            follows: (next == Some(&Follows)).then_some(at + 1),
        }
    };
    (0..=chain.len()).map(unit).collect()
}

/// The config of the units of one chain. The paths of a unit lie in a folder of its name.
fn config(units: &[Unit], config: &mut String) {
    for unit in units {
        let name = &unit.name;
        let mut line = |text: String| writeln!(config, "{text}").unwrap();
        // The boundary of a check unit leads to it by a name that it follows, as its rule does.
        line(format!(
            "[boundary.{name}-files]\npaths = ['{name}/boundary/**']"
        ));
        line(format!("[step.{name}]\ncommand = ['true']"));
        line(format!("inputs = ['{name}/step/a.txt']"));
        if !unit.check {
            line(format!(
                "[[rule]]\npaths = ['{name}/rule/**']\nowner = '{name}'"
            ));
        }
        line(format!(
            "[target.{name}]\nboundary = '{name}-files'\nneeds = ['{name}']"
        ));
        line(format!(
            "reads = ['{name}/reads/a.txt']\nrewrites = ['{name}/rewrites/a.txt']"
        ));
        let named = |at: &usize| format!("'{}'", units[*at].name);
        if unit.parts.is_empty() {
            line("runner = 'command'\ncommand = ['true']".to_owned());
        } else {
            let parts: Vec<_> = unit.parts.iter().map(named).collect();
            line(format!("runner = 'parts'\nparts = [{}]", parts.join(", ")));
        }
        if unit.check {
            line("rung = 'lint'".to_owned());
        }
        if unit.part {
            line("selection = 'opt-in'".to_owned());
        }
        if let Some(by) = &unit.covered_by {
            line(format!("covered-by = [{}]", named(by)));
        }
        if let Some(follows) = &unit.follows {
            line(format!("follows = [{}]", named(follows)));
        }
    }
}

/// The names of the targets and of the parts that ran, and did not answer with an old pass. A run
/// of a `parts` target counts when one of its parts ran.
fn ran(sample: &Sample, names: &[&str]) -> BTreeSet<String> {
    let doc = asked(sample, &[&["run"], names].concat());
    let mut ran = BTreeSet::new();
    for row in doc["targets"].as_array().unwrap() {
        let name = |row: &Value| row["name"].as_str().unwrap().to_owned();
        let parts = row["parts"].as_array().cloned().unwrap_or_default();
        let parts: Vec<_> = parts
            .iter()
            .filter(|part| part["reused"].is_null())
            .collect();
        let whole = !row["parts"].is_array() && row["cache"]["state"] != "reused";
        if whole || !parts.is_empty() {
            ran.insert(name(row));
        }
        ran.extend(parts.into_iter().map(name));
    }
    ran
}

/// What is wrong in one chain after an edit of the paths of the unit at the place `edited`.
fn wrong(
    units: &[Unit],
    edited: usize,
    (selected, ran): (&BTreeSet<String>, &BTreeSet<String>),
) -> Option<String> {
    let is = |set: &BTreeSet<String>, at: usize| set.contains(&units[at].name);
    // The targets that a full run starts for the edit: the selected ones, those that do the work of
    // one, and those that run one as a part.
    let mut starts: BTreeSet<usize> = (0..units.len()).filter(|at| is(selected, *at)).collect();
    starts.insert(edited);
    loop {
        let covering = starts.iter().filter_map(|at| units[*at].covered_by);
        let mut more: Vec<usize> = covering.collect();
        let runs = |unit: &Unit| unit.parts.iter().any(|part| starts.contains(part));
        more.extend((0..units.len()).filter(|at| runs(&units[*at])));
        let before = starts.len();
        starts.extend(more);
        if starts.len() == before {
            break;
        }
    }
    // A path that leads to no part of a `parts` target starts each of them.
    let whole = |unit: &&Unit| !unit.parts.iter().any(|part| starts.contains(part));
    let started = starts.iter().map(|at| &units[*at]);
    let parts: Vec<_> = started
        .filter(whole)
        .flat_map(|unit| unit.parts.clone())
        .collect();
    starts.extend(parts);
    let expected: BTreeSet<_> = starts.iter().map(|at| units[*at].name.clone()).collect();
    // Only a target that covers the work of one that is selected may start without a word.
    let silent = |at: &usize| {
        let covers = units.iter().any(|unit| unit.covered_by == Some(*at));
        let of_covering = |unit: &Unit| {
            let mut parts = unit.parts.iter();
            parts.any(|part| units.iter().any(|unit| unit.covered_by == Some(*part)))
        };
        !units[*at].part && !is(selected, *at) && !covers && !of_covering(&units[*at])
    };
    let of: BTreeSet<_> = units.iter().map(|unit| unit.name.clone()).collect();
    let ran: BTreeSet<_> = ran.intersection(&of).cloned().collect();
    let selected: BTreeSet<_> = selected.intersection(&of).collect();
    (ran != expected || starts.iter().any(silent))
        .then(|| format!("selects {selected:?}, and {ran:?} ran, not {expected:?}"))
}

/// How many edits of the units at the place `at` were tried, and those that are wrong.
fn edits(at: usize) -> (usize, Vec<String>) {
    let chains: Vec<_> = chains().iter().map(|chain| units(chain)).collect();
    let sample = Sample::new();
    let dir = sample.dir.path();
    // Three of these projects run side by side, and other tests beside them.
    let mut text = "[share]\ncpu = '2'\nmemory = '1GiB'\n".to_owned();
    for units in &chains {
        config(units, &mut text);
        for (unit, kind) in units.iter().flat_map(|unit| KINDS.map(|kind| (unit, kind))) {
            write(dir, &format!("{}/{kind}/a.txt", unit.name), "one\n");
        }
    }
    crate::common::write_test_project(dir.join("fastgate.toml"), &text).unwrap();
    commit(dir, "every kind on every route");
    let all = chains.iter().flatten().filter(|unit| !unit.part);
    let all: Vec<_> = all.map(|unit| unit.name.as_str()).collect();
    ran(&sample, &all);
    assert_eq!(ran(&sample, &all), BTreeSet::new());
    let (mut tried, mut found) = (0, Vec::new());
    // The chains share nothing, so one run tells of an edit in each.
    for kind in KINDS {
        let edited = |units: &&Vec<Unit>| {
            let unit = units.get(at);
            unit.is_some_and(|unit| !(unit.check && ["boundary", "rule"].contains(&kind)))
        };
        let edited: Vec<_> = chains.iter().filter(edited).collect();
        let path = |units: &Vec<Unit>| format!("{}/{kind}/a.txt", units[at].name);
        for units in &edited {
            write(dir, &path(units), "two\n");
        }
        let because = |reason: &Value| {
            let path = reason["path"].as_str();
            path.is_some_and(|path| path.ends_with(&format!("/{kind}/a.txt")))
        };
        let selected = picked(&sample, &["test", "lint"], &because);
        let ran = ran(&sample, &all);
        for units in &edited {
            if let Some(why) = wrong(units, at, (&selected, &ran)) {
                found.push(format!("{} {why}", path(units)));
            }
            write(dir, &path(units), "one\n");
        }
        tried += edited.len();
    }
    (tried, found)
}

#[test]
fn every_kind_on_every_route_selects_what_it_starts_again() {
    let (mut tried, mut found) = (0, Vec::new());
    std::thread::scope(|threads| {
        let places = [0, 1, 2].map(|at| threads.spawn(move || edits(at)));
        for place in places {
            let (edits, wrong) = place.join().unwrap();
            tried += edits;
            found.extend(wrong);
        }
    });
    assert!(tried > 150, "{tried}");
    assert!(found.is_empty(), "{}", found.join("\n"));
}
