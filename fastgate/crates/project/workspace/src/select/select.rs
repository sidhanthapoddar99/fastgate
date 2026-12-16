//! Selection: changed paths in, a plan with reasons out. Pure, so every case is a plain-data test.
//!
//! The steps, in order:
//! 1. Every target whose `reads` match a path is selected directly, even when a rule ignores the path.
//! 2. Each path takes the first rule that matches it; an `ignore` rule counts it as ignored.
//! 3. An owner that is a `selects` group picks its targets directly; any other owner is reached.
//! 4. `reaches` is followed from every reached name until nothing new is added; `@default` is every
//!    default target.
//! 5. Default and affected targets that were reached or picked are selected; opt-in ones never are.
//! 6. Each path is judged on its own. One that matched no rule, sits outside the project root, or
//!    selects no target although it was meant to (owned, or ignored but read) makes the plan every
//!    default target as well as what the other paths selected, because a guess would be worse than
//!    a full run, and another path's change must never hide it.
//! 7. A selected target whose `covered-by` target runs is kept as covered, not run.
//! 8. When every path was ignored and no target reads one, the plan is empty and a run passes.
//! 9. When no path changed, the plan is empty and a run exits 3, because nothing was checked.
//!
//! The plan is the test plan: a check unit, of the lint, format or typecheck rung, never takes part,
//! so adding one can never change which tests run. The plan keeps every name the paths reached, and
//! each check rung's plan is built from that by [`crate::select::rung::for_rung`].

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
    pick_changes(compiled, changes, Defaults::Tests)
}

/// A selection to project onto check rungs. Check-only projects need no default test runner.
pub fn select_checks(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    pick_changes(compiled, changes, Defaults::Checks)
}

#[derive(Clone, Copy)]
enum Defaults {
    Tests,
    Checks,
}

fn pick_changes(
    compiled: &Compiled,
    changes: &Changes,
    defaults: Defaults,
) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
    let traces = traces(compiled, changes)?;
    if traces.is_empty() {
        return Ok(empty(Outcome::NothingChanged, traces, BTreeMap::new()));
    }
    let Picked {
        reasons,
        by_path,
        reached,
    } = pick(model, &traces);
    let fallback: Vec<Reason> = traces
        .iter()
        .zip(&by_path)
        .filter_map(|(t, picked)| fallback_reason(model, t, *picked))
        .collect();
    if !fallback.is_empty() {
        return fall_back(model, fallback, (reasons, reached), traces, defaults);
    }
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

/// The plan when a path selected nothing: every default target, keeping what the paths picked and
/// reached.
fn fall_back(
    model: &Model,
    fallback: Vec<Reason>,
    (reasons, reached): (
        BTreeMap<String, Vec<Reason>>,
        BTreeMap<String, BTreeSet<String>>,
    ),
    traces: Vec<PathTrace>,
    defaults: Defaults,
) -> Result<Plan, Vec<Diagnostic>> {
    let unowned = fallback
        .iter()
        .any(|r| matches!(r.why, Why::Unowned | Why::OutsideRoot));
    let outcome = if unowned {
        Outcome::Unowned
    } else {
        Outcome::NoTargetReached
    };
    let mut plan =
        everything(model, outcome, fallback, reasons, traces, defaults).map_err(|d| vec![*d])?;
    plan.reached = reached;
    Ok(plan)
}

/// Each changed path's trace, inside the root first, then those outside it.
fn traces(compiled: &Compiled, changes: &Changes) -> Result<Vec<PathTrace>, Vec<Diagnostic>> {
    let mut traces = Vec::new();
    let mut faults = Vec::new();
    for path in &changes.paths {
        match trace(compiled, path) {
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
        readers: Vec::new(),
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
    everything(
        compiled.model(),
        Outcome::FullRun,
        why,
        BTreeMap::new(),
        Vec::new(),
        Defaults::Tests,
    )
}

/// What one path selects on its own, and why. A path outside the project root runs every default
/// target, as it does when git reports it.
pub fn explain(compiled: &Compiled, place: &Place) -> Result<Plan, Vec<Diagnostic>> {
    let changes = match place {
        Place::Inside(path) => Changes {
            paths: vec![path.clone()],
            outside: Vec::new(),
        },
        Place::Outside(path) => Changes {
            paths: Vec::new(),
            outside: vec![path.clone()],
        },
    };
    select(compiled, &changes)
}

/// One path's fate and readers. Two `owns` rules matching the path is an error, even when an
/// explicit rule takes it first, because the order between them was never written down.
pub fn trace(compiled: &Compiled, path: &str) -> fastgate_diag::Result<PathTrace> {
    let model = compiled.model();
    let readers = compiled
        .readers(path)
        .map(|(name, p)| (name.to_string(), p.clone()))
        .collect();
    let hits = compiled.rules().hits(path);
    let owners: Vec<(usize, &str)> = hits
        .iter()
        .filter_map(|h| owns_target(model, h.rule).map(|t| (h.rule, t)))
        .collect();
    if owners.len() > 1 {
        return Err(Box::new(owns_overlap(model, path, &owners)));
    }
    let fate = fate(model, hits.first());
    let shadowed = hits
        .iter()
        .skip(1)
        .map(|h| RuleRef {
            index: h.rule,
            pattern: h.pattern.clone(),
        })
        .collect();
    Ok(PathTrace {
        path: path.to_string(),
        fate,
        readers,
        shadowed,
    })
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

fn owns_target(model: &Model, rule: usize) -> Option<&str> {
    match &model.rules[rule].origin {
        RuleOrigin::Owns { target } => Some(target),
        RuleOrigin::Explicit => None,
    }
}

fn owns_overlap(model: &Model, path: &str, owners: &[(usize, &str)]) -> Diagnostic {
    let names: Vec<String> = owners.iter().map(|(_, t)| format!("`{t}`")).collect();
    Diagnostic::error(
        &codes::select::OWNS_OVERLAP,
        format!("`{path}` matches the `owns` of {}", names.join(", ")),
    )
    .at(model.rules[owners[0].0].source.clone())
    .note("narrow the `owns` lists so one target owns the path, or place these paths with `[[rule]]`s")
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

/// Why one path makes the plan every default target, or `None`. `picked` says whether the path
/// selected a target on its own. A path that matched no rule or sits outside the root always
/// counts. An owned path counts when its owner reaches no selectable target, and an ignored path
/// counts when targets read it but none of them is selectable, because each was meant to select
/// something and selects nothing, so the rules are wrong.
fn fallback_reason(model: &Model, t: &PathTrace, picked: bool) -> Option<Reason> {
    let why = match &t.fate {
        Fate::Unowned => Why::Unowned,
        Fate::OutsideRoot => Why::OutsideRoot,
        _ if picked => return None,
        Fate::Owned { rule, owner } => Why::NoTargetReached {
            rule: rule.clone(),
            owner: Some(owner.clone()),
        },
        Fate::Ignored { rule } if test_readers(model, t).next().is_some() => Why::NoTargetReached {
            rule: rule.clone(),
            owner: None,
        },
        Fate::Ignored { .. } => return None,
    };
    Some(Reason {
        path: Some(t.path.clone()),
        why,
    })
}

/// Every default target with the fallback's reasons, and every target the paths selected with its
/// own, then covering applied. With no default target the run would check nothing, which is
/// FG4020.
fn everything(
    model: &Model,
    outcome: Outcome,
    why: Vec<Reason>,
    selected: BTreeMap<String, Vec<Reason>>,
    paths: Vec<PathTrace>,
    defaults: Defaults,
) -> fastgate_diag::Result<Plan> {
    let mut picked: BTreeMap<String, Vec<Reason>> = default_targets(model)
        .map(|name| (name.to_string(), why.clone()))
        .collect();
    if picked.is_empty() && matches!(defaults, Defaults::Tests) {
        return Err(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            format!(
                "{}, so the plan is every default target, and the config has none",
                fallback_cause(outcome, &why)
            ),
        )
        .boxed());
    }
    for (name, reasons) in selected {
        picked.entry(name).or_default().extend(reasons);
    }
    let (run, covered) = split_covered(model, picked);
    Ok(Plan {
        outcome,
        run,
        covered,
        fallback: why,
        paths,
        reached: BTreeMap::new(),
        cargo_checks: BTreeMap::new(),
    })
}

/// Why a plan falls back to every default target, in words.
fn fallback_cause(outcome: Outcome, why: &[Reason]) -> String {
    let unowned = |r: &&Reason| matches!(r.why, Why::Unowned | Why::OutsideRoot);
    let first = match outcome {
        Outcome::Unowned => why.iter().find(unowned),
        _ => why.first(),
    };
    let path = first.and_then(|r| r.path.as_deref());
    match (outcome, path) {
        (Outcome::FullRun, _) => "no change set was given".to_string(),
        (Outcome::Unowned, Some(p)) => format!("`{p}` matches no rule or is outside the project"),
        (_, Some(p)) => format!("the rules reach no target from `{p}`"),
        (_, None) => "the rules reach no target from the changes".to_string(),
    }
}

/// What the paths select: each selectable test target with its reasons, for each path whether it
/// selected one, and every name each path reached.
struct Picked {
    reasons: BTreeMap<String, Vec<Reason>>,
    by_path: Vec<bool>,
    reached: BTreeMap<String, BTreeSet<String>>,
}

/// Steps 1, 3, 4 and 5: the selectable test targets the paths read or reach, each with its reasons.
fn pick(model: &Model, traces: &[PathTrace]) -> Picked {
    let mut picked = Picked {
        reasons: BTreeMap::new(),
        by_path: Vec::with_capacity(traces.len()),
        reached: BTreeMap::new(),
    };
    let mut reaches: HashMap<&str, Reach> = HashMap::new();
    for t in traces {
        let mut found = read_reasons(model, t);
        let mut names: Vec<&str> = test_readers(model, t).map(|(n, _)| n.as_str()).collect();
        if let Fate::Owned { rule, owner } = &t.fate {
            let r = reaches
                .entry(owner.as_str())
                .or_insert_with(|| reach(model, owner));
            found.extend(owner_reasons(model, r, rule, owner, &t.path));
            names.extend(reached_names(r));
        }
        for name in names {
            picked
                .reached
                .entry(name.to_owned())
                .or_default()
                .insert(t.path.clone());
        }
        found.retain(|(name, _)| {
            let target = &model.targets[name];
            target.selection != SelectionKind::OptIn && target.rung == Rung::Test
        });
        picked.by_path.push(!found.is_empty());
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
    fn covering(
        model: &Model,
        name: &str,
        picked: &BTreeMap<String, Vec<Reason>>,
        memo: &mut HashMap<String, Option<String>>,
    ) -> Option<String> {
        if let Some(known) = memo.get(name) {
            return known.clone();
        }
        let by = model.targets[name]
            .covered_by
            .iter()
            .map(|n| n.name.as_str())
            .find(|by| picked.contains_key(*by) && covering(model, by, picked, memo).is_none());
        let by = by.map(String::from);
        memo.insert(name.to_string(), by.clone());
        by
    }
    let mut memo = HashMap::new();
    let mut run = Vec::new();
    let mut covered = Vec::new();
    for name in picked.keys() {
        let by = covering(model, name, &picked, &mut memo);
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
