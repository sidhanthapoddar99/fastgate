//! One rung's plan from the plan the changes made. Selection runs once over every target; each
//! rung then keeps its own.
//!
//! - The test rung keeps its test targets, so a check unit never enters a test run.
//! - A check rung (lint, format or typecheck) keeps the check units of that rung the changes
//!   selected through their own rules, and adds each unit that `follows` a target or group the
//!   changes selected or reached, as Studio maps each selected test target to its check target.
//! - A plan of every default target, the full run or a fallback, keeps every default unit of the
//!   rung, because a guess would be worse than a full run.

use crate::model::{Model, RuleAction, Rung, SelectionKind};
use crate::plan::{Covered, Outcome, Plan, Planned, Reason, Why};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use std::collections::BTreeSet;

/// The plan of `rung` alone.
pub fn for_rung(model: &Model, plan: Plan, rung: Rung) -> Plan {
    let of_rung = |name: &str| model.targets.get(name).is_some_and(|t| t.rung == rung);
    let reached = reached_names(&plan);
    let Plan {
        outcome,
        run,
        covered,
        paths,
    } = plan;
    let mut run: Vec<Planned> = run.into_iter().filter(|p| of_rung(&p.name)).collect();
    let covered: Vec<Covered> = covered
        .into_iter()
        .filter(|c| of_rung(&c.target.name))
        .collect();
    if rung != Rung::Test && outcome == Outcome::Selected {
        let present: BTreeSet<String> = run
            .iter()
            .map(|p| p.name.clone())
            .chain(covered.iter().map(|c| c.target.name.clone()))
            .collect();
        run.extend(followers(model, rung, &reached, &present));
        run.sort_by(|a, b| a.name.cmp(&b.name));
    }
    let outcome = match outcome {
        // Paths selected targets, but none of this rung: nothing of the rung runs, and that passes.
        Outcome::Selected if run.is_empty() && covered.is_empty() => Outcome::AllIgnored,
        o => o,
    };
    Plan {
        outcome,
        run,
        covered,
        paths,
    }
}

/// Every target and group the plan selected or reached: the targets it runs or covers, and each
/// owner and `reaches` step on their way.
fn reached_names(plan: &Plan) -> BTreeSet<String> {
    let planned = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    let mut names = BTreeSet::new();
    for p in planned {
        names.insert(p.name.clone());
        for r in &p.reasons {
            if let Why::Owner { owner, via, .. } | Why::Selects { owner, via, .. } = &r.why {
                names.insert(owner.clone());
                names.extend(via.iter().cloned());
            }
        }
    }
    names
}

/// The units of `rung` not already present that follow one of the `reached` names. An opt-in unit
/// runs only by name.
fn followers(
    model: &Model,
    rung: Rung,
    reached: &BTreeSet<String>,
    present: &BTreeSet<String>,
) -> Vec<Planned> {
    model
        .targets
        .iter()
        .filter(|(name, t)| {
            t.rung == rung && t.selection != SelectionKind::OptIn && !present.contains(*name)
        })
        .filter_map(|(name, t)| {
            let reasons: Vec<Reason> = t
                .follows
                .iter()
                .filter(|f| reached.contains(&f.name))
                .map(|f| Reason {
                    path: None,
                    why: Why::Follows {
                        name: f.name.clone(),
                    },
                })
                .collect();
            (!reasons.is_empty()).then(|| Planned {
                name: name.clone(),
                reasons,
            })
        })
        .collect()
}

/// A check unit owns no path, because a path it owned would select it alone and drop out of the
/// test plan; it follows the test targets instead. A test target follows nothing.
pub(crate) fn check(model: &Model, faults: &mut Vec<Diagnostic>) {
    for rule in &model.rules {
        let RuleAction::Owner(owner) = &rule.action else {
            continue;
        };
        if model
            .targets
            .get(owner)
            .is_some_and(|t| t.rung != Rung::Test)
        {
            faults.push(
                Diagnostic::error(
                    &code::CHECK_UNIT_SHAPE,
                    format!(
                        "`{owner}` is a check unit, so it owns no path; give it `follows` instead"
                    ),
                )
                .at(rule.source.clone()),
            );
        }
    }
    for (name, t) in &model.targets {
        if let (Rung::Test, Some(first)) = (t.rung, t.follows.first()) {
            faults.push(
                Diagnostic::error(
                    &code::CHECK_UNIT_SHAPE,
                    format!("`{name}` is a test target, so it follows nothing"),
                )
                .at(first.source.clone()),
            );
        }
    }
}
