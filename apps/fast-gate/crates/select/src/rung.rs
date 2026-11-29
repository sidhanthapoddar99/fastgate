//! One rung's plan from the test plan the changes made. Selection makes the test plan alone, so a
//! check unit can never change which tests run; each check rung is then built beside it.
//!
//! - The test rung is the test plan.
//! - A check rung (lint, format or typecheck) runs each of its units that `follows` a name a changed
//!   path reached, opt-in names and groups that lost the explanation to another included, and each
//!   unit whose own `reads` matched a path. An opt-in unit runs only by name.
//! - When the test plan is the full run or a fallback, the rung also runs every default unit, with
//!   the same reasons, because a guess would be worse than a full run.
//! - `covered-by` applies between the units of the rung, as between tests.

use crate::compiled::Compiled;
use crate::model::{Rung, SelectionKind};
use crate::plan::{Outcome, Plan, Reason, Why};
use crate::select::split_covered;
use fast_gate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};

/// The plan of `rung` alone.
pub fn for_rung(compiled: &Compiled, mut plan: Plan, rung: Rung) -> fast_gate_diag::Result<Plan> {
    let model = compiled.model();
    if rung == Rung::Test {
        for path in &mut plan.paths {
            path.readers
                .retain(|(name, _)| model.targets[name].rung == rung);
        }
        return Ok(plan);
    }
    let check_reads = check_readers(compiled, &mut plan, rung);
    let wide = fallback(&plan);
    let units = model.targets.iter().filter(|(_, t)| t.rung == rung);
    if !wide.is_empty()
        && !units
            .clone()
            .any(|(_, t)| t.selection == SelectionKind::Default)
    {
        return Err(Box::new(Diagnostic::error(
            &codes::select::NO_DEFAULT_TARGETS,
            format!("the {rung:?} rung needs a default unit for this plan"),
        )));
    }
    let mut picked: BTreeMap<String, Vec<Reason>> = BTreeMap::new();
    for (name, t) in units.filter(|(_, t)| t.selection != SelectionKind::OptIn) {
        let mut reasons = follows(
            &plan,
            &check_reads,
            t.follows.iter().map(|f| f.name.as_str()),
        );
        reasons.extend(reads(&plan, name));
        if t.selection == SelectionKind::Default {
            reasons.extend(wide.iter().cloned());
        }
        if !reasons.is_empty() {
            picked.insert(name.clone(), reasons);
        }
    }
    let (run, covered) = split_covered(model, picked);
    let outcome = match plan.outcome {
        // Paths changed, but no unit of this rung follows what they reached: nothing to check, and
        // that passes.
        Outcome::Selected if run.is_empty() && covered.is_empty() => Outcome::AllIgnored,
        Outcome::AllIgnored if !run.is_empty() => Outcome::Selected,
        o => o,
    };
    Ok(Plan {
        outcome,
        run,
        covered,
        ..plan
    })
}

// Check readers come from the compiled model, including when the input plan was already
// projected to the test rung. Keep their trigger names separate from the test plan.
fn check_readers(
    compiled: &Compiled,
    plan: &mut Plan,
    rung: Rung,
) -> BTreeMap<String, BTreeSet<String>> {
    let model = compiled.model();
    let mut check_reads = BTreeMap::<String, BTreeSet<String>>::new();
    for path in &mut plan.paths {
        path.readers.clear();
        if matches!(path.fate, crate::Fate::OutsideRoot) {
            continue;
        }
        for (name, pattern) in compiled.readers(&path.path) {
            let reader_rung = model.targets[name].rung;
            if reader_rung != Rung::Test {
                check_reads
                    .entry(name.to_owned())
                    .or_default()
                    .insert(path.path.clone());
            }
            if reader_rung == rung {
                path.readers.push((name.to_owned(), pattern.clone()));
            }
        }
    }
    check_reads
}

/// A reason for each path that reached a name the unit follows.
fn follows<'a>(
    plan: &Plan,
    check_reads: &BTreeMap<String, BTreeSet<String>>,
    names: impl Iterator<Item = &'a str>,
) -> Vec<Reason> {
    let mut out = Vec::new();
    for name in names {
        let paths = plan.reached.get(name).or_else(|| check_reads.get(name));
        for path in paths.into_iter().flatten() {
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

/// The test plan's reasons for running every default target, when it is the full run or a
/// fallback; none otherwise.
fn fallback(plan: &Plan) -> Vec<Reason> {
    if !matches!(
        plan.outcome,
        Outcome::FullRun | Outcome::Unowned | Outcome::NoTargetReached
    ) {
        return Vec::new();
    }
    let all = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    let mut out: Vec<Reason> = Vec::new();
    for r in all.flat_map(|p| &p.reasons) {
        let wide = matches!(
            r.why,
            Why::FullRun | Why::Unowned | Why::OutsideRoot | Why::NoTargetReached { .. }
        );
        if wide && !out.contains(r) {
            out.push(r.clone());
        }
    }
    out
}
