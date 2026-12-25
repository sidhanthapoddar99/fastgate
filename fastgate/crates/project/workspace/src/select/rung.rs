//! One rung's plan from the test plan the changes made. Selection makes the test plan alone, so a
//! check unit can never change which tests run; each check rung is then built beside it.
//!
//! - The test rung is the test plan.
//! - A check rung (lint, format or typecheck) runs each of its units that `follows` a name a changed
//!   path reached, opt-in names and groups that lost the explanation to another included, and each
//!   unit whose own `reads` matched a path. An opt-in unit runs only by name.
//! - When the test plan is the full run, the rung also runs every default unit, for that reason.
//! - `covered-by` applies between the units of the rung, as between tests.

use crate::select::compiled::Compiled;
use crate::select::hand::{Reasons, hand_on, taken, takes};
use crate::select::model::{RuleAction, Rung, SelectionKind};
use crate::select::plan::{Changes, Fate, Outcome, Plan, Reason, UnverifiedInput, Why};
use crate::select::select::split_covered;
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The plan of `rung` alone.
pub fn for_rung(compiled: &Compiled, plan: Plan, rung: Rung) -> fastgate_diag::Result<Plan> {
    for_rung_with_inputs_and_configs(compiled, plan, rung, &[], &BTreeMap::new())
}

/// Include unverified inputs and changed native configs in this rung's triggers.
pub fn for_rung_with_inputs_and_configs(
    compiled: &Compiled,
    mut plan: Plan,
    rung: Rung,
    inputs: &[UnverifiedInput],
    configs: &BTreeMap<String, BTreeSet<String>>,
) -> fastgate_diag::Result<Plan> {
    let model = compiled.model();
    let external = unverified_triggers(model, inputs);
    if rung == Rung::Test {
        for path in &mut plan.paths {
            path.keep_rung(model, rung);
        }
        let mut all = plan.take_all();
        for name in external.keys() {
            if model.targets.get(name).is_some_and(|t| t.rung == rung) {
                let reasons = unverified_reasons(&external, name);
                all.entry(name.clone()).or_default().extend(reasons);
            }
        }
        return Ok(taken(model, plan, all, (rung, None)));
    }
    let triggers = check_triggers(compiled, &mut plan, rung, configs);
    let full_run = &plan.full_run;
    let units = model.targets.iter().filter(|(_, t)| t.rung == rung);
    if !full_run.is_empty()
        && !units
            .clone()
            .any(|(_, t)| t.selection == SelectionKind::Default)
    {
        return Err(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            format!("the {rung:?} rung needs a default unit for this plan"),
        )
        .boxed());
    }
    let mut picked = Reasons::new();
    for (name, t) in units {
        let mut reasons = follows(&triggers, t.follows.iter().map(|f| f.name.as_str()));
        reasons.extend(reads(&plan, name));
        reasons.extend(plan.cargo_checks.get(name).into_iter().flatten().cloned());
        reasons.extend(configs.get(name).into_iter().flatten().map(|path| Reason {
            path: Some(path.clone()),
            why: Why::ToolConfig,
        }));
        reasons.extend(unverified_reasons(&external, name));
        // What leads to a part leads to the unit that runs it, once for each path.
        let known: BTreeSet<_> = reasons.iter().map(|reason| reason.path.clone()).collect();
        let parts = model.parts.get(name).into_iter().flatten();
        let parts = follows(&triggers, parts.map(String::as_str)).into_iter();
        reasons.extend(parts.filter(|reason| !known.contains(&reason.path)));
        if t.selection == SelectionKind::Default {
            reasons.extend(full_run.iter().cloned());
        }
        if !reasons.is_empty() {
            picked.insert(name.clone(), reasons);
        }
    }
    require_no_excluded_trigger(compiled, &plan, rung, &picked)?;
    Ok(taken(model, plan, picked, (rung, None)))
}

/// A test plan with those of its targets that a command names, one that runs by name alone too.
pub fn among(compiled: &Compiled, mut plan: Plan, names: &[String]) -> Plan {
    let all = plan.take_all();
    taken(compiled.model(), plan, all, (Rung::Test, Some(names)))
}

/// `plan` with each of `unseen`, a target and the reason that its pass counts a file Git cannot
/// show changed, and each unit of `rung` that follows such a target, directly or through others,
/// with the same reason, as a unit follows an unverified input: the file is not among the changed
/// paths, so a follower must check its whole scope. What reaches a part reaches each target that
/// runs it, and what reaches a unit that this run does not take reaches those that count its
/// files. A target in `settled` is one whose own record holds all that its key counts, and shows
/// no change, so what another target counts is nothing to it. A target of another rung, an opt-in
/// one or one the model does not know runs only through these, as Git's own changes would leave
/// it. That a target is not green is a reason for itself alone. With `asked`, the targets a command names, exactly those can join, an opt-in one too.
pub fn with_unseen(
    compiled: &Compiled,
    mut plan: Plan,
    run: (Rung, Option<&[String]>),
    unseen: Vec<(String, Reason)>,
    settled: &BTreeSet<String>,
) -> Plan {
    let model = compiled.model();
    let mut triggers = BTreeMap::<String, BTreeSet<usize>>::new();
    for (name, reason) in &unseen {
        // Two parts can count the same file, which is one reason to run the target they are of.
        let index = unseen.iter().position(|(_, known)| known == reason);
        for name in model.run_as(name) {
            if model.targets.contains_key(name) {
                triggers.entry(name.to_owned()).or_default().extend(index);
            }
        }
    }
    let own: BTreeSet<String> = triggers.keys().cloned().collect();
    propagate(model, &mut triggers);
    for (_, indexes) in triggers.iter_mut().filter(|(name, _)| !own.contains(*name)) {
        indexes.retain(|index| !not_green(&unseen[*index].1.why));
    }
    let reason = |index: usize| unseen[index].1.clone();
    let mut all: Reasons = triggers
        .into_iter()
        .map(|(name, indexes)| (name, indexes.into_iter().map(reason).collect()))
        .collect();
    let takes = takes(model, run);
    let itself = |name: &str, reason: &Reason| unseen.iter().any(|(n, r)| n == name && r == reason);
    let mut led = hand_on(model, &mut all, &takes, &|_, name, reason| {
        itself(name, reason)
    });
    for (name, reasons) in &mut all {
        if settled.contains(name) && !own.contains(name) {
            reasons.retain(|reason| !recorded(&reason.why));
        }
    }
    all.retain(|_, reasons| !reasons.is_empty());
    led.retain(|(name, _)| all.contains_key(name));
    plan.led.extend(led.into_iter().map(|(name, _)| name));
    all.retain(|name, _| takes(name));
    if all.is_empty() {
        return plan;
    }
    let mut picked = plan.take_picked();
    for (name, reasons) in all {
        picked.entry(name).or_default().extend(reasons);
    }
    with_picks(model, plan, picked)
}

const fn not_green(why: &Why) -> bool {
    use crate::select::plan::Unseen::NotGreen;
    matches!(why, Why::Unseen { by: NotGreen { .. }, .. })
}

/// Whether the record of a target's last pass gave this reason, or the lack of a file in it.
fn recorded(why: &Why) -> bool {
    use crate::select::plan::Unseen::{Declared, Linked, Moved, Reach};
    matches!(why, Why::Unseen { by, .. } if matches!(by, Declared | Moved | Linked | Reach))
}

pub(in crate::select) fn with_picks(
    model: &crate::select::Model,
    plan: Plan,
    picked: BTreeMap<String, Vec<Reason>>,
) -> Plan {
    let (run, covered) = split_covered(model, picked);
    let outcome = match plan.outcome {
        // Paths changed, but no unit of this rung follows what they reached: nothing to check, and
        // that passes.
        Outcome::Selected if run.is_empty() && covered.is_empty() => Outcome::AllIgnored,
        Outcome::AllIgnored | Outcome::NothingChanged if !run.is_empty() => Outcome::Selected,
        o => o,
    };
    Plan {
        outcome,
        run,
        covered,
        ..plan
    }
}

fn unverified_triggers(
    model: &crate::select::Model,
    inputs: &[UnverifiedInput],
) -> BTreeMap<String, BTreeSet<String>> {
    let mut triggers = BTreeMap::<String, BTreeSet<String>>::new();
    for input in inputs {
        for target in &input.targets {
            triggers
                .entry(target.clone())
                .or_default()
                .insert(input.label.clone());
        }
    }
    propagate(model, &mut triggers);
    triggers
}

fn unverified_reasons(triggers: &BTreeMap<String, BTreeSet<String>>, target: &str) -> Vec<Reason> {
    triggers
        .get(target)
        .into_iter()
        .flatten()
        .map(|label| Reason {
            path: Some(label.clone()),
            why: Why::UnverifiedInput,
        })
        .collect()
}

// Check the concrete paths. An exception can match just part of an owner rule's glob, and a
// later rule can still give an excluded path a test owner. Neither proves the check rung ran.
fn require_no_excluded_trigger(
    compiled: &Compiled,
    plan: &Plan,
    rung: Rung,
    picked: &BTreeMap<String, Vec<Reason>>,
) -> fastgate_diag::Result<()> {
    let model = compiled.model();
    let mut triggers = BTreeMap::<String, BTreeSet<String>>::new();
    for trace in &plan.paths {
        let Fate::Owned { rule, .. } = &trace.fate else {
            continue;
        };
        for excluded in compiled.rules().excluded_before(&trace.path, rule.index) {
            if let RuleAction::Owner(owner) = &model.rules[excluded].action {
                for name in crate::select::reach::reach(model, owner).names() {
                    triggers.entry(name).or_default().insert(trace.path.clone());
                }
            }
        }
    }
    if triggers.is_empty() {
        return Ok(());
    }
    propagate(model, &mut triggers);
    for (name, unit) in &model.targets {
        if unit.rung == rung
            && unit.selection != SelectionKind::OptIn
            && !picked.contains_key(name)
            && let Some(path) = triggers.get(name).and_then(|paths| paths.first())
        {
            return Err(Diagnostic::error(
                &codes::select::EXCLUDED_CHECK_TRIGGER,
                format!("`{path}` matched an excluded owner rule that would select `{name}`"),
            )
            .boxed());
        }
    }
    Ok(())
}

// Rebuild the check readers from the compiled model when the input is already a test
// projection. Keep check trigger paths separate from the selection used by tests.
fn check_triggers(
    compiled: &Compiled,
    plan: &mut Plan,
    rung: Rung,
    configs: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, BTreeSet<String>> {
    let model = compiled.model();
    let mut triggers = plan.reached.clone();
    for (unit, reasons) in &plan.cargo_checks {
        triggers
            .entry(unit.clone())
            .or_default()
            .extend(reasons.iter().filter_map(|reason| reason.path.clone()));
    }
    for path in &mut plan.paths {
        path.readers.clear();
        // A check unit names no test database.
        path.databases.clear();
        if matches!(path.fate, crate::select::Fate::OutsideRoot) {
            continue;
        }
        for (name, pattern) in compiled.readers(&path.path) {
            let reader_rung = model.targets[name].rung;
            if reader_rung != Rung::Test {
                triggers
                    .entry(name.to_owned())
                    .or_default()
                    .insert(path.path.clone());
            }
            if reader_rung == rung {
                path.readers.push((name.to_owned(), pattern.clone()));
            }
        }
    }
    for (name, paths) in configs {
        triggers
            .entry(name.clone())
            .or_default()
            .extend(paths.iter().cloned());
    }
    propagate(model, &mut triggers);
    triggers
}

/// Those of `paths` that lead to one of `names`, a target or a check unit, by the config alone.
pub fn led_to<'a>(
    compiled: &Compiled,
    names: impl Iterator<Item = &'a str>,
    paths: Vec<String>,
) -> Result<BTreeSet<String>, Vec<Diagnostic>> {
    let changes = Changes {
        paths,
        ..Changes::default()
    };
    let mut plan = crate::select::select::select(compiled, &changes)?;
    let triggers = check_triggers(compiled, &mut plan, Rung::Test, &BTreeMap::new());
    let led = names.filter_map(|name| triggers.get(name)).flatten();
    Ok(led.cloned().collect())
}

/// Hands what led to each name on to the check units that follow it and to the target that runs it
/// as a part.
pub(in crate::select) fn propagate<T: Clone + Ord>(
    model: &crate::select::Model,
    triggers: &mut BTreeMap<String, BTreeSet<T>>,
) {
    let mut followers = BTreeMap::<&str, Vec<&str>>::new();
    for (name, target) in model
        .targets
        .iter()
        .filter(|(_, target)| target.rung != Rung::Test)
    {
        for follow in &target.follows {
            followers.entry(&follow.name).or_default().push(name);
        }
    }
    for (name, parts) in &model.parts {
        for part in parts {
            followers.entry(part).or_default().push(name);
        }
    }
    let mut pending = VecDeque::from_iter(triggers.keys().cloned());
    while let Some(name) = pending.pop_front() {
        if let Some(next) = followers.get(name.as_str()) {
            let paths = triggers[&name].clone();
            for &follower in next {
                let reached = triggers.entry(follower.to_owned()).or_default();
                let previous = reached.len();
                reached.extend(paths.iter().cloned());
                if reached.len() != previous {
                    pending.push_back(follower.to_owned());
                }
            }
        }
    }
}

/// A reason for each path that reached a name the unit follows.
fn follows<'a>(
    triggers: &BTreeMap<String, BTreeSet<String>>,
    names: impl Iterator<Item = &'a str>,
) -> Vec<Reason> {
    let mut out = Vec::new();
    for name in names {
        for path in triggers.get(name).into_iter().flatten() {
            out.push(Reason {
                path: Some(path.clone()),
                why: Why::Follows {
                    name: name.to_owned(),
                },
            });
        }
    }
    out
}

/// A reason for each path the unit's own `reads` matched.
fn reads(plan: &Plan, unit: &str) -> Vec<Reason> {
    plan.paths
        .iter()
        .flat_map(|t| {
            t.readers
                .iter()
                .filter(|(n, _)| n == unit)
                .map(move |(_, p)| (t, p))
        })
        .map(|(t, pattern)| Reason {
            path: Some(t.path.clone()),
            why: Why::Reads {
                pattern: pattern.clone(),
            },
        })
        .collect()
}
