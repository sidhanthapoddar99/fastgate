//! Selection: changed paths in, a plan with reasons out. Pure, so every case is a plain-data test.
//!
//! Every matching boundary selects its members and users. Explicit reads
//! also select a target directly, even if the file itself is ignored.
//! Changes outside the project or its boundaries add no test targets.
//!
//! The plan is the test plan: a check unit, of the lint, format or typecheck rung, never takes part,
//! so adding one can never change which tests run. The plan keeps every name the paths reached, and
//! each check rung's plan is built from that by [`crate::select::rung::for_rung`].

use crate::boundary::Tracking;
use crate::select::compiled::Compiled;
use crate::select::matcher::RuleHit;
use crate::select::model::{Model, RuleAction, RuleOrigin, Rung, SelectionKind};
use crate::select::plan::{
    Changes, Covered, Fate, Outcome, PathTrace, Place, Plan, Planned, Reason, RuleRef, Why,
};
use crate::select::reach::{Reach, default_targets, reach};
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The plan for these changes, or the config faults that make one impossible.
pub fn select(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    pick_changes(compiled, changes)
}

/// A selection to project onto check rungs. Check-only projects need no default test runner.
pub fn select_checks(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    pick_changes(compiled, changes)
}

fn pick_changes(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
    let traces = traces(compiled, changes)?;
    if traces.is_empty() {
        return Ok(empty(Outcome::NothingChanged, traces, BTreeMap::new()));
    }
    let Picked { reasons, reached } = pick(model, &traces);
    if reasons.is_empty() {
        return Ok(empty(Outcome::AllIgnored, traces, reached));
    }
    let (run, covered) = split_covered(model, reasons);
    Ok(Plan {
        outcome: Outcome::Selected,
        fallback: Vec::new(),
        run,
        covered,
        paths: traces,
        reached,
        cargo_checks: BTreeMap::new(),
    })
}

/// The plan when Git's list of changes cannot narrow the run, for `reason`, such as a tracked
/// symlink that can redirect any input: every automatic target on the requested rung, also one
/// that only changes select.
pub fn every_automatic(
    compiled: &Compiled,
    changes: &Changes,
    rung: Rung,
    reason: Reason,
) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
    let mut paths = traces(compiled, changes)?;
    for path in &mut paths {
        path.readers
            .retain(|(name, _)| model.targets[name].rung == rung);
        path.databases
            .retain(|(name, ..)| model.targets[name].rung == rung);
    }
    let picked = model
        .targets
        .iter()
        .filter(|(_, target)| target.rung == rung && target.selection != SelectionKind::OptIn)
        .map(|(name, _)| (name.clone(), vec![reason.clone()]))
        .collect();
    let (run, covered) = split_covered(model, picked);
    Ok(Plan {
        outcome: Outcome::Selected,
        fallback: Vec::new(),
        run,
        covered,
        paths,
        reached: BTreeMap::new(),
        cargo_checks: BTreeMap::new(),
    })
}

/// Each changed path's trace, inside the root first, then those outside it.
fn traces(compiled: &Compiled, changes: &Changes) -> Result<Vec<PathTrace>, Vec<Diagnostic>> {
    let mut traces = Vec::new();
    let mut faults = Vec::new();
    for path in &changes.paths {
        match trace(compiled, path, changes.tracking(path)) {
            Ok(t) => traces.push(t),
            Err(d) => faults.push(*d),
        }
    }
    if !faults.is_empty() {
        return Err(faults);
    }
    traces.extend(changes.outside.iter().map(|path| PathTrace {
        path: path.clone(),
        fate: Fate::OutsideRoot,
        also_owned: Vec::new(),
        readers: Vec::new(),
        databases: Vec::new(),
        shadowed: Vec::new(),
    }));
    Ok(traces)
}

/// The full run: every default target, with no change set. A config with no default target is
/// FG4020, because that run would check nothing.
pub fn full(compiled: &Compiled) -> fastgate_diag::Result<Plan> {
    let why = vec![Reason {
        path: None,
        why: Why::FullRun,
    }];
    let model = compiled.model();
    let picked: BTreeMap<_, _> = default_targets(model)
        .map(|name| (name.to_owned(), why.clone()))
        .collect();
    if picked.is_empty() {
        return Err(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            "the project has no default targets",
        )
        .boxed());
    }
    let (run, covered) = split_covered(model, picked);
    Ok(Plan {
        outcome: Outcome::FullRun,
        run,
        covered,
        fallback: why,
        paths: Vec::new(),
        reached: BTreeMap::new(),
        cargo_checks: BTreeMap::new(),
    })
}

/// What one path selects on its own, and why. A path outside the project reaches no boundary.
pub fn explain(compiled: &Compiled, place: &Place) -> Result<Plan, Vec<Diagnostic>> {
    let changes = match place {
        Place::Inside(path) => Changes {
            paths: vec![path.clone()],
            ..Changes::default()
        },
        Place::Outside(path) => Changes {
            outside: vec![path.clone()],
            ..Changes::default()
        },
    };
    select(compiled, &changes)
}

/// One path's first explicit rule, all matching boundaries and its declared readers. A boundary's
/// built-in list applies to the path as `tracking` says.
pub fn trace(
    compiled: &Compiled,
    path: &str,
    tracking: Tracking,
) -> fastgate_diag::Result<PathTrace> {
    let model = compiled.model();
    let readers = compiled
        .readers(path)
        .map(|(name, p)| (name.to_string(), p.clone()))
        .collect();
    let databases = compiled
        .database_readers(path)
        .map(|(name, database, p)| (name.to_owned(), database.to_owned(), p.clone()))
        .collect();
    let hits = compiled.rules().hits(path);
    let deciding = deciding(compiled, &hits, path, tracking);
    let first = deciding.first().copied();
    let outcome = match (first, hits.first()) {
        (None, Some(hit)) => Fate::Ignored {
            rule: RuleRef {
                index: hit.rule,
                pattern: hit.pattern.clone(),
            },
        },
        _ => fate(model, first),
    };
    let also_owned = deciding
        .iter()
        .skip(1)
        .filter_map(|h| match fate(model, Some(h)) {
            Fate::Owned { rule, owner } => Some((rule, owner)),
            _ => None,
        })
        .collect();
    let shadowed = hits
        .iter()
        .filter(|h| !in_boundary(model, h.rule) && !compiled.ignores(h.rule, path, tracking))
        .filter(|h| first.is_none_or(|f| f.rule != h.rule))
        .map(|h| RuleRef {
            index: h.rule,
            pattern: h.pattern.clone(),
        })
        .collect();
    Ok(PathTrace {
        path: path.to_string(),
        fate: outcome,
        also_owned,
        readers,
        databases,
        shadowed,
    })
}

/// Those of `hits` that decide whose the path is: every boundary that counts it, or else the first
/// explicit rule.
fn deciding<'h, 'c>(
    compiled: &Compiled,
    hits: &'h [RuleHit<'c>],
    path: &str,
    tracking: Tracking,
) -> Vec<&'h RuleHit<'c>> {
    let active = hits
        .iter()
        .filter(|h| !compiled.ignores(h.rule, path, tracking));
    let mut boundaries: Vec<_> = active
        .clone()
        .filter(|h| in_boundary(compiled.model(), h.rule))
        .collect();
    if boundaries.is_empty() {
        boundaries.extend(active.take(1));
    }
    boundaries
}

fn in_boundary(model: &Model, rule: usize) -> bool {
    matches!(model.rules[rule].origin, RuleOrigin::Boundary { .. })
}

/// The rules that decide whose the path is, by index, as [`trace`] finds them. The key of a
/// target asks this too, so that it holds every file whose change selects the target.
/// [`Compiled::leads`] says which rules lead to a target.
pub fn deciding_rules(compiled: &Compiled, path: &str, tracking: Tracking) -> Vec<usize> {
    let hits = compiled.rules().hits(path);
    let deciding = deciding(compiled, &hits, path, tracking);
    deciding.into_iter().map(|hit| hit.rule).collect()
}

/// What the first rule that matched does with the path; no rule leaves it unowned.
fn fate(model: &Model, first: Option<&RuleHit<'_>>) -> Fate {
    let Some(first) = first else {
        return Fate::Unowned;
    };
    let rule = RuleRef {
        index: first.rule,
        pattern: first.pattern.clone(),
    };
    match &model.rules[first.rule].action {
        RuleAction::Ignore => Fate::Ignored { rule },
        RuleAction::Owner(owner) => Fate::Owned {
            rule,
            owner: owner.clone(),
        },
    }
}

fn empty(
    outcome: Outcome,
    paths: Vec<PathTrace>,
    reached: BTreeMap<String, BTreeSet<String>>,
) -> Plan {
    Plan {
        outcome,
        run: Vec::new(),
        covered: Vec::new(),
        fallback: Vec::new(),
        paths,
        reached,
        cargo_checks: BTreeMap::new(),
    }
}

/// What the paths select: each selectable test target with its reasons, for each path whether it
/// selected one, and every name each path reached.
struct Picked {
    reasons: BTreeMap<String, Vec<Reason>>,
    reached: BTreeMap<String, BTreeSet<String>>,
}

/// Steps 1, 3, 4 and 5: the selectable test targets the paths read or reach, each with its reasons.
fn pick(model: &Model, traces: &[PathTrace]) -> Picked {
    let mut picked = Picked {
        reasons: BTreeMap::new(),
        reached: BTreeMap::new(),
    };
    let mut reaches: HashMap<&str, Reach> = HashMap::new();
    for t in traces {
        let mut found = read_reasons(model, t);
        // A database path selects its targets and reaches nothing else, so it widens no other
        // target's narrowing, as a path that only an unrelated target reaches would.
        found.extend(t.database_reasons());
        let mut names: Vec<String> = test_readers(model, t).map(|(n, _)| n.clone()).collect();
        let first = match &t.fate {
            Fate::Owned { rule, owner } => Some((rule, owner)),
            _ => None,
        };
        for (rule, owner) in first
            .into_iter()
            .chain(t.also_owned.iter().map(|(r, o)| (r, o)))
        {
            let r = reaches
                .entry(owner.as_str())
                .or_insert_with(|| reach(model, owner));
            found.extend(owner_reasons(model, r, rule, owner, &t.path));
            names.extend(reached_names(r).map(str::to_owned));
        }
        for name in names {
            picked
                .reached
                .entry(name)
                .or_default()
                .insert(t.path.clone());
        }
        found.retain(|(name, _)| {
            let target = &model.targets[name];
            target.selection != SelectionKind::OptIn && target.rung == Rung::Test
        });
        for (name, reason) in found {
            picked.reasons.entry(name).or_default().push(reason);
        }
    }
    picked
}

/// Every name an owner's reach got to: followed, picked by a `selects` group, or named by one.
fn reached_names(r: &Reach) -> impl Iterator<Item = &str> {
    r.followed
        .keys()
        .chain(r.direct.keys())
        .chain(&r.named)
        .map(String::as_str)
}

fn test_readers<'a>(
    model: &'a Model,
    t: &'a PathTrace,
) -> impl Iterator<Item = &'a (String, crate::select::Pattern)> {
    t.readers
        .iter()
        .filter(|(name, _)| model.targets[name].rung == Rung::Test)
}

/// Step 1: each target that reads the path.
fn read_reasons(model: &Model, t: &PathTrace) -> Vec<(String, Reason)> {
    test_readers(model, t)
        .map(|(target, pattern)| {
            let why = Why::Reads {
                pattern: pattern.clone(),
            };
            let path = Some(t.path.clone());
            (target.clone(), Reason { path, why })
        })
        .collect()
}

/// Steps 3 and 4: each target the owner reaches or a `selects` group picks, with its chain.
fn owner_reasons(
    model: &Model,
    r: &Reach,
    rule: &RuleRef,
    owner: &str,
    path: &str,
) -> Vec<(String, Reason)> {
    let found = r.followed.keys().map(|n| (n, false));
    let found = found.chain(r.direct.keys().map(|n| (n, true)));
    found
        .filter(|(name, _)| model.targets.contains_key(*name))
        .map(|(name, direct)| {
            let (rule, owner) = (rule.clone(), owner.to_string());
            let why = if direct {
                let via = r.direct_chain(name);
                Why::Selects { rule, owner, via }
            } else {
                let via = r.chain(name);
                Why::Owner { rule, owner, via }
            };
            let path = Some(path.to_string());
            (name.clone(), Reason { path, why })
        })
        .collect()
}

/// Step 7: a picked target runs unless a target in its `covered-by` runs. `covered-by` has no loop,
/// which the compiled model guarantees, so this ends.
pub(in crate::select) fn split_covered(
    model: &Model,
    picked: BTreeMap<String, Vec<Reason>>,
) -> (Vec<Planned>, Vec<Covered>) {
    split_unless(model, picked, &|_| false)
}

/// Which of `names` need not run, because a target in their `covered-by` runs too, and which one.
/// A name that `stays` runs whatever covers it.
pub fn covered(
    model: &Model,
    names: &[String],
    stays: &dyn Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    let picked = names.iter().map(|name| (name.clone(), Vec::new()));
    let (_, covered) = split_unless(model, picked.collect(), stays);
    covered.into_iter().map(|c| (c.target.name, c.by)).collect()
}

fn split_unless(
    model: &Model,
    picked: BTreeMap<String, Vec<Reason>>,
    stays: &dyn Fn(&str) -> bool,
) -> (Vec<Planned>, Vec<Covered>) {
    fn covering(
        model: &Model,
        name: &str,
        picked: &BTreeMap<String, Vec<Reason>>,
        stays: &dyn Fn(&str) -> bool,
        memo: &mut HashMap<String, Option<String>>,
    ) -> Option<String> {
        if let Some(known) = memo.get(name) {
            return known.clone();
        }
        let names = model.targets[name].covered_by.iter().map(|n| &n.name);
        let by = names
            .filter(|by| !stays(name) && picked.contains_key(*by))
            .find(|by| covering(model, by, picked, stays, memo).is_none())
            .cloned();
        memo.insert(name.to_string(), by.clone());
        by
    }
    let mut memo = HashMap::new();
    let mut run = Vec::new();
    let mut covered = Vec::new();
    for name in picked.keys() {
        let by = covering(model, name, &picked, stays, &mut memo);
        let target = Planned {
            name: name.clone(),
            reasons: picked[name].clone(),
        };
        match by {
            Some(by) => covered.push(Covered { target, by }),
            None => run.push(target),
        }
    }
    (run, covered)
}
