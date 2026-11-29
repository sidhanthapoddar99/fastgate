//! Selection: changed paths in, a plan with reasons out. Pure, so every case is a plain-data test.
//!
//! The steps, in order:
//! 1. Every target whose `reads` match a path is selected directly, even when a rule ignores the path.
//! 2. Each path takes the first rule that matches it; an `ignore` rule counts it as ignored.
//! 3. An owner that is a `selects` group picks its targets directly; any other owner is reached.
//! 4. `reaches` is followed from every reached name until nothing new is added; `@default` is every
//!    default target.
//! 5. A path that matched no rule, or sits outside the project root, makes the plan every default
//!    target, because a guess would be worse than a full run.
//! 6. Default and affected targets that were reached or picked are selected; opt-in ones never are.
//! 7. A selected target whose `covered-by` target runs is kept as covered, not run.
//! 8. When every path was ignored and no target reads one, the plan is empty and a run passes.
//! 9. When paths changed but no target was selected, the rules are wrong: every default target.
//! 10. When no path changed, the plan is empty and a run exits 3, because nothing was checked.

use crate::compiled::Compiled;
use crate::model::{Model, RuleAction, RuleOrigin, SelectionKind};
use crate::plan::{
    Changes, Covered, Fate, Outcome, PathTrace, Place, Plan, Planned, Reason, RuleRef, Why,
};
use crate::reach::{Reach, default_targets, reach};
use fast_gate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, HashMap};

/// The plan for these changes, or the config faults that make one impossible.
pub fn select(compiled: &Compiled, changes: &Changes) -> Result<Plan, Vec<Diagnostic>> {
    let model = compiled.model();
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
    if traces.is_empty() {
        return Ok(empty(Outcome::NothingChanged, traces));
    }
    let unowned = fallback_reasons(&traces);
    if !unowned.is_empty() {
        return everything(model, Outcome::Unowned, unowned, traces).map_err(|d| vec![*d]);
    }
    let picked = pick(model, &traces);
    if picked.is_empty() {
        let all_ignored = traces
            .iter()
            .all(|t| matches!(t.fate, Fate::Ignored { .. }) && t.readers.is_empty());
        if all_ignored {
            return Ok(empty(Outcome::AllIgnored, traces));
        }
        let why = traces.iter().filter_map(reached_nothing).collect();
        return everything(model, Outcome::NoTargetReached, why, traces).map_err(|d| vec![*d]);
    }
    let (run, covered) = split_covered(model, picked);
    Ok(Plan {
        outcome: Outcome::Selected,
        run,
        covered,
        paths: traces,
    })
}

/// The full run: every default target, with no change set. A config with no default target is
/// FG4020, because that run would check nothing.
pub fn full(compiled: &Compiled) -> fast_gate_diag::Result<Plan> {
    let why = vec![Reason {
        path: None,
        why: Why::FullRun,
    }];
    everything(compiled.model(), Outcome::FullRun, why, Vec::new())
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
pub fn trace(compiled: &Compiled, path: &str) -> fast_gate_diag::Result<PathTrace> {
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
    let fate = match hits.first() {
        None => Fate::Unowned,
        Some(first) => {
            let rule = &model.rules[first.rule];
            let rule_ref = RuleRef {
                index: first.rule,
                pattern: first.pattern.clone(),
            };
            match &rule.action {
                RuleAction::Ignore => Fate::Ignored { rule: rule_ref },
                RuleAction::Owner(owner) => Fate::Owned {
                    rule: rule_ref,
                    owner: owner.clone(),
                },
            }
        }
    };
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

fn empty(outcome: Outcome, paths: Vec<PathTrace>) -> Plan {
    Plan {
        outcome,
        run: Vec::new(),
        covered: Vec::new(),
        paths,
    }
}

/// The reason a path counts toward a fallback when the changes reach no target: the rule it took
/// and its owner. An ignored path counts only when a target reads it, as only then was it meant
/// to select something.
fn reached_nothing(t: &PathTrace) -> Option<Reason> {
    let (rule, owner) = match &t.fate {
        Fate::Owned { rule, owner } => (rule.clone(), Some(owner.clone())),
        Fate::Ignored { rule } if !t.readers.is_empty() => (rule.clone(), None),
        _ => return None,
    };
    Some(Reason {
        path: Some(t.path.clone()),
        why: Why::NoTargetReached { rule, owner },
    })
}

/// One reason per path that no rule can place, for a fallback to every default target.
fn fallback_reasons(traces: &[PathTrace]) -> Vec<Reason> {
    traces
        .iter()
        .filter_map(|t| {
            let why = match t.fate {
                Fate::Unowned => Why::Unowned,
                Fate::OutsideRoot => Why::OutsideRoot,
                _ => return None,
            };
            Some(Reason {
                path: Some(t.path.clone()),
                why,
            })
        })
        .collect()
}

/// Every default target, each with the same reasons, then covering applied. With no default
/// target the run would check nothing, which is FG4020.
fn everything(
    model: &Model,
    outcome: Outcome,
    why: Vec<Reason>,
    paths: Vec<PathTrace>,
) -> fast_gate_diag::Result<Plan> {
    let picked: BTreeMap<String, Vec<Reason>> = default_targets(model)
        .map(|name| (name.to_string(), why.clone()))
        .collect();
    if picked.is_empty() {
        return Err(Box::new(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            format!(
                "{}, so the plan is every default target, and the config has none",
                fallback_cause(outcome, &why)
            ),
        )));
    }
    let (run, covered) = split_covered(model, picked);
    Ok(Plan {
        outcome,
        run,
        covered,
        paths,
    })
}

/// Why a plan falls back to every default target, in words.
fn fallback_cause(outcome: Outcome, why: &[Reason]) -> String {
    let path = why.iter().find_map(|r| r.path.as_deref());
    match (outcome, path) {
        (Outcome::FullRun, _) => "no change set was given".to_string(),
        (Outcome::Unowned, Some(p)) => format!("`{p}` matches no rule or is outside the project"),
        (_, Some(p)) => format!("the rules reach no target from `{p}`"),
        (_, None) => "the rules reach no target from the changes".to_string(),
    }
}

/// Steps 1, 3, 4 and 6: the selectable targets the paths reach or pick, each with its reasons.
fn pick(model: &Model, traces: &[PathTrace]) -> BTreeMap<String, Vec<Reason>> {
    let mut reasons: BTreeMap<String, Vec<Reason>> = BTreeMap::new();
    let mut reaches: HashMap<&str, Reach> = HashMap::new();
    for t in traces {
        for (target, pattern) in &t.readers {
            reasons.entry(target.clone()).or_default().push(Reason {
                path: Some(t.path.clone()),
                why: Why::Reads {
                    pattern: pattern.clone(),
                },
            });
        }
        let Fate::Owned { rule, owner } = &t.fate else {
            continue;
        };
        let r = reaches
            .entry(owner.as_str())
            .or_insert_with(|| reach(model, owner));
        let found = r.followed.keys().map(|n| (n, false));
        let found = found.chain(r.direct.keys().map(|n| (n, true)));
        for (name, direct) in found {
            if !model.targets.contains_key(name) {
                continue;
            }
            let via = if direct {
                r.direct_chain(name)
            } else {
                r.chain(name)
            };
            let (rule, owner) = (rule.clone(), owner.clone());
            let why = if direct {
                Why::Selects { rule, owner, via }
            } else {
                Why::Owner { rule, owner, via }
            };
            reasons.entry(name.clone()).or_default().push(Reason {
                path: Some(t.path.clone()),
                why,
            });
        }
    }
    reasons.retain(|name, _| model.targets[name].selection != SelectionKind::OptIn);
    reasons
}

/// Step 7: a picked target runs unless a target in its `covered-by` runs. `covered-by` has no loop,
/// which the compiled model guarantees, so this ends.
fn split_covered(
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
