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

use crate::model::{Model, Rung, SelectionKind};
use crate::plan::{Outcome, Plan, Reason, Why};
use crate::select::split_covered;
use std::collections::BTreeMap;

/// The plan of `rung` alone.
pub fn for_rung(model: &Model, mut plan: Plan, rung: Rung) -> Plan {
    for path in &mut plan.paths {
        path.readers
            .retain(|(name, _)| model.targets[name].rung == rung);
    }
    if rung == Rung::Test {
        return plan;
    }
    let mut picked: BTreeMap<String, Vec<Reason>> = BTreeMap::new();
    let units = model
        .targets
        .iter()
        .filter(|(_, t)| t.rung == rung && t.selection != SelectionKind::OptIn);
    for (name, t) in units {
        let mut reasons = follows(&plan, t.follows.iter().map(|f| f.name.as_str()));
        reasons.extend(reads(&plan, name));
        if t.selection == SelectionKind::Default {
            reasons.extend(fallback(&plan));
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
    Plan {
        outcome,
        run,
        covered,
        ..plan
    }
}

/// A reason for each path that reached a name the unit follows.
fn follows<'a>(plan: &Plan, names: impl Iterator<Item = &'a str>) -> Vec<Reason> {
    let mut out = Vec::new();
    for name in names {
        for path in plan.reached.get(name).into_iter().flatten() {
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
