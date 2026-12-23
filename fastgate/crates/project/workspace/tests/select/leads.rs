//! The table of what leads to a target gives the answer that the selection gives, asked the other
//! way round: every kind of path, on every route from one unit to another, up to two routes deep.

use crate::selection::common::{M, names, pat, plan};
use fastgate_workspace::boundary::Tracking;
use fastgate_workspace::select::{
    Compiled, DatabasePaths, Model, Pattern, Rung, SelectionKind, Target, UnverifiedInput,
    deciding_rules, for_rung_with_inputs_and_configs,
};
use std::collections::{BTreeMap, BTreeSet};

/// How the work of one unit hangs on the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// The kinds of path that can select a unit, each with a file of its own.
const KINDS: [&str; 5] = ["rule", "reads", "rewrites", "step", "database"];

/// Every chain that the config allows: a part runs no parts itself.
fn chains() -> Vec<Vec<Route>> {
    let every = [Covers, Follows, PartOf, Runs];
    let mut chains: Vec<Vec<Route>> = vec![Vec::new()];
    chains.extend(every.map(|route| vec![route]));
    let pairs = every.into_iter().flat_map(|a| every.map(|b| vec![a, b]));
    chains.extend(pairs.filter(|pair| !matches!(pair[..], [PartOf, PartOf] | [Runs, Runs])));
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

/// The units of one chain, the first one first, with every kind of path at each.
fn chain(mut model: M, chain: &[Route]) -> M {
    let routes: Vec<_> = chain.iter().map(|route| format!("{route:?}")).collect();
    let name = |at: usize| format!("unit-{}-{at}", routes.join("-").to_lowercase());
    for at in 0..=chain.len() {
        let (own, before) = (name(at), at.checked_sub(1).map(|before| chain[before]));
        let next = chain.get(at);
        let check = is_check(&chain[at..]);
        let part = before == Some(Runs) || next == Some(&PartOf);
        let selection = match part {
            true => SelectionKind::OptIn,
            false => SelectionKind::Default,
        };
        let path = |kind: &str| format!("{own}/{kind}");
        if !check {
            model = model.owner(&[&path("rule")], &own);
        }
        model = model.target_with(&own, selection, &[], &[&path("reads")], &[]);
        let database = DatabasePaths {
            globs: vec![pat(&path("database"))],
            files: Vec::new(),
        };
        let target = model.0.targets.get_mut(&own).unwrap();
        target.rewrites = vec![pat(&path("rewrites"))];
        target.made_from = vec![pat(&path("step"))];
        if check {
            target.rung = Rung::Lint;
        } else if next != Some(&Runs) && before != Some(PartOf) {
            target.database = Some(own.clone());
            model.0.databases.insert(own.clone(), database);
        }
        let target = model.0.targets.get_mut(&own).unwrap();
        if let Some(Follows) = next {
            target.follows = names("follows", &[&name(at + 1)]);
        }
        if let Some(Covers) = before {
            target.covered_by = names("covered-by", &[&name(at - 1)]);
        }
        let runs = (next == Some(&Runs)).then(|| name(at + 1));
        let runs = runs.or_else(|| (before == Some(PartOf)).then(|| name(at - 1)));
        if let Some(part) = runs {
            model.0.parts.entry(own).or_default().push(part);
        }
    }
    model
}

fn parts<'a>(model: &'a Model, name: &str) -> &'a [String] {
    model.parts.get(name).map_or(&[], Vec::as_slice)
}

/// The targets that a change of `path` selects, and those that do their work in a wider run. A run
/// of every target leaves out a covered `bearer` of the path too, also an opt-in one.
fn needed(compiled: &Compiled, bearer: &str, path: &str) -> BTreeSet<String> {
    let model = compiled.model();
    let stepped = |name: &String| {
        model.targets[name]
            .made_from
            .iter()
            .any(|step| step.glob == path)
    };
    let targets = model
        .targets
        .iter()
        .filter(|(name, _)| stepped(name) || parts(model, name).iter().any(stepped));
    let input = UnverifiedInput {
        label: path.to_owned(),
        targets: targets.map(|(name, _)| name.clone()).collect(),
    };
    let mut found = BTreeSet::from([bearer.to_owned()]);
    for rung in [Rung::Test, Rung::Lint] {
        let inputs = std::slice::from_ref(&input);
        let plan = plan(compiled, &[path]);
        let configs = BTreeMap::new();
        let plan = for_rung_with_inputs_and_configs(compiled, plan, rung, inputs, &configs);
        let plan = plan.unwrap();
        let covered = plan.covered.iter().map(|covered| &covered.target.name);
        found.extend(plan.run.iter().map(|run| &run.name).chain(covered).cloned());
    }
    loop {
        let covering = found
            .iter()
            .flat_map(|name| &model.targets[name].covered_by);
        let mut wider: Vec<String> = covering.map(|by| by.name.clone()).collect();
        let runs = |parts: &Vec<String>| parts.iter().any(|part| found.contains(part));
        let suites = model.parts.iter().filter(|(_, parts)| runs(parts));
        wider.extend(suites.map(|(suite, _)| suite.clone()));
        let before = found.len();
        found.extend(wider);
        if found.len() == before {
            return found;
        }
    }
}

/// Whether the table says that `path` counts for `target` by its own declarations.
fn holds(compiled: &Compiled, target: &str, path: &str) -> bool {
    let led = compiled.leads().to(target).unwrap();
    let mut rules = deciding_rules(compiled, path, Tracking::Tracked).into_iter();
    rules.any(|rule| led.rules.contains(&rule)) || led.globs().any(|glob| glob.glob == path)
}

/// Whether `path` leads to a suite that runs `part`, and to no part of that suite.
fn left_to(compiled: &Compiled, part: &str, path: &str) -> bool {
    let rules = deciding_rules(compiled, path, Tracking::Tracked);
    let leads = |own: &BTreeSet<usize>, mut globs: &mut dyn Iterator<Item = &Pattern>| {
        rules.iter().any(|rule| own.contains(rule)) || (&mut globs).any(|glob| glob.glob == path)
    };
    let suites = compiled.leads().suites().iter();
    let mut suites = suites.filter(|suite| suite.parts.iter().any(|own| own == part));
    suites.any(|suite| {
        leads(&suite.rules, &mut suite.reads.iter().chain(&suite.listed))
            && !leads(&suite.held_rules, &mut suite.held.iter())
    })
}

#[test]
fn every_kind_on_every_route_counts_where_it_selects() {
    let model = chains()
        .iter()
        .fold(M::new(), |model, routes| chain(model, routes));
    let compiled = model.compile();
    let model = compiled.model();
    let targets = &model.targets;
    let mut checked = 0;
    for (bearer, of) in targets {
        for kind in KINDS {
            // A check unit owns no path, and only a test that runs by itself names a database.
            if kind == "rule" && of.rung != Rung::Test
                || kind == "database" && of.database.is_none()
            {
                continue;
            }
            let path = format!("{bearer}/{kind}");
            let needs = needed(&compiled, bearer, &path);
            // The steps of a suite run before each part, whose key holds them.
            let step = |whole: &str| kind == "step" && whole == bearer;
            let counts = |part: &str| {
                let mut wholes = model.run_as(part).skip(1);
                wholes.any(step) || holds(&compiled, part, &path) || left_to(&compiled, part, &path)
            };
            for (name, target) in targets {
                let needed = needs.contains(name);
                let run = parts(model, name);
                if !run.is_empty() {
                    // A suite has no key: its parts answer for it. A part has one key for all the
                    // suites that run it.
                    let counted = run.iter().any(|part| counts(part));
                    let shares = |of: &Vec<String>| of.iter().any(|part| run.contains(part));
                    let mut with = model.parts.iter().filter(|(_, of)| shares(of));
                    let any = with.any(|(suite, _)| needs.contains(suite));
                    assert_eq!(counted, any, "{path} of the parts of {name}");
                } else if target.selection != SelectionKind::OptIn {
                    assert_eq!(holds(&compiled, name, &path), needed, "{path} of {name}");
                }
                checked += usize::from(needed);
            }
        }
    }
    assert!(checked > 200, "{checked}");
}

/// A `parts` target over three parts, which reads what its parts read and one file more.
fn suite(reads: &[&str]) -> Compiled {
    let part = |model: M, name: &str, reads: &[&str]| {
        model.target_with(name, SelectionKind::OptIn, &[], reads, &[])
    };
    let mut model = M::new()
        .owner(&["area/**"], "area")
        .owner(&["one/**"], "one")
        .owner(&["free/**"], "suite")
        .reaches("area", &["suite", "one", "two", "three"])
        .target_with("suite", SelectionKind::Default, &[], reads, &[]);
    model = part(model, "one", &["shared/a", "both"]);
    model = part(model, "two", &["both"]);
    model = part(model, "three", &[]);
    let parts = ["one", "two", "three"].map(String::from).into();
    model.0.parts.insert("suite".into(), parts);
    model.compile()
}

#[test]
fn a_file_of_a_suite_counts_for_the_parts_that_name_it_or_else_for_all() {
    let compiled = suite(&["shared/a", "shared/b", "both"]);
    let parts = |path: &str| -> Vec<&str> {
        let counts = |part: &&str| holds(&compiled, part, path) || left_to(&compiled, part, path);
        ["one", "two", "three"].into_iter().filter(counts).collect()
    };
    assert_eq!(parts("shared/a"), ["one"]);
    assert_eq!(parts("both"), ["one", "two"]);
    assert_eq!(parts("one/x"), ["one"]);
    for all in ["shared/b", "free/x", "area/x"] {
        assert_eq!(parts(all), ["one", "two", "three"], "{all}");
    }
    assert!(parts("elsewhere").is_empty());
}

/// Where every part lies in the suite's own area and names what the suite names, the suite adds
/// nothing, so the table asks nothing more of a part.
#[test]
fn a_suite_whose_parts_name_everything_leaves_them_nothing() {
    let compiled = suite(&["shared/a", "both"]);
    let [own] = compiled.leads().suites() else {
        panic!("one suite has a rule of its own")
    };
    assert_eq!(
        (own.reads.len(), own.listed.len(), own.rules.len()),
        (0, 0, 1)
    );
    let mut model = compiled.model().clone();
    model.rules.retain(|rule| rule.paths[0].glob != "free/**");
    let compiled = Compiled::new(model).unwrap();
    assert!(compiled.leads().suites().is_empty());
}

/// Two targets share what a look found for one of them only where the same leads to both, by the
/// text of every glob and not by the line it stands on.
#[test]
fn targets_are_alike_only_where_everything_that_leads_to_them_is() {
    let compiled = suite(&["both"]);
    let alike = |model: &Model, other: &str| {
        let compiled = Compiled::new(model.clone()).unwrap();
        compiled.leads().alike("two", other)
    };
    let mut model = compiled.model().clone();
    let glob = |glob: &str| Pattern::in_file(glob.into(), std::path::Path::new("elsewhere.toml"));
    let set = |model: &mut Model, change: &dyn Fn(&mut Target)| {
        change(model.targets.get_mut("three").unwrap());
    };
    assert!(!alike(&model, "three"), "one reads a file more");
    set(&mut model, &|three| three.reads = vec![glob("both")]);
    assert!(alike(&model, "three"), "the same text in another file");
    let changes: [&dyn Fn(&mut Target); 3] = [
        &|three| three.rewrites = vec![glob("both")],
        &|three| three.made_from = vec![glob("both")],
        &|three| three.reads = vec![glob("both"), glob("both")],
    ];
    for change in changes {
        let mut model = model.clone();
        set(&mut model, change);
        assert!(!alike(&model, "three"));
    }
    model.parts.get_mut("suite").unwrap().pop();
    assert!(!alike(&model, "three"), "another suite runs it");
    let leads = compiled.leads();
    assert!(!leads.alike("nobody", "no one") && !leads.alike("two", "nobody"));
}
