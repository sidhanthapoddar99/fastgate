//! The shape a check unit must keep so selection never confuses it with a test: it owns no path
//! and no rule names it, so it never enters the test plan; it is selected only by what it
//! `follows` or `reads`, and a default unit has one of them; and `covered-by` stays within one
//! rung. A test target follows nothing.

use crate::model::{GroupEdges, Model, Name, RuleAction, Rung, SelectionKind, Target};
use fast_gate_diag::{Diagnostic, Location, codes};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn check(model: &Model, faults: &mut Vec<Diagnostic>) {
    named_units(model, faults);
    check_cycles(model, faults);
    for (name, t) in &model.targets {
        target_shape(model, name, t, faults);
    }
}

fn fault(why: String, at: &Location) -> Diagnostic {
    Diagnostic::error(&codes::lint::CHECK_UNIT_SHAPE, why).at(at.clone())
}

fn check_cycles(model: &Model, faults: &mut Vec<Diagnostic>) {
    let mut triggers = anchor_names(model);
    crate::rung::propagate(model, &mut triggers);
    for (name, target) in &model.targets {
        if target.rung != Rung::Test && !triggers.contains_key(name) && follows_itself(model, name)
        {
            faults.push(fault(
                format!("`{name}` is in a check follower cycle with no reachable trigger"),
                &target.source,
            ));
        }
    }
}

fn anchor_names(model: &Model) -> BTreeMap<String, BTreeSet<()>> {
    let mut names = BTreeMap::new();
    let mut mark = |name: String| {
        names.insert(name, BTreeSet::from([()]));
    };
    for (name, _) in model.targets.iter().filter(|(_, t)| !t.reads.is_empty()) {
        mark(name.clone());
    }
    let owners = model
        .rules
        .iter()
        .filter_map(|rule| match &rule.action {
            RuleAction::Owner(name) => Some(name),
            RuleAction::Ignore => None,
        })
        .collect::<BTreeSet<_>>();
    for owner in owners {
        let reached = crate::reach::reach(model, owner);
        for name in reached
            .followed
            .into_keys()
            .chain(reached.direct.into_keys())
            .chain(reached.named)
        {
            mark(name);
        }
    }
    names
}

fn follows_itself(model: &Model, name: &str) -> bool {
    let mut pending = vec![&model.targets[name]];
    let mut seen = BTreeSet::new();
    while let Some(unit) = pending.pop() {
        for edge in &unit.follows {
            if edge.name == name {
                return true;
            }
            if seen.insert(&edge.name)
                && let Some(target) = model
                    .targets
                    .get(&edge.name)
                    .filter(|t| t.rung != Rung::Test)
            {
                pending.push(target);
            }
        }
    }
    false
}

/// A check unit that a rule makes an owner, or that a `reaches` or `selects` names, either of which
/// would put it in the test plan.
fn named_units(model: &Model, faults: &mut Vec<Diagnostic>) {
    let is_unit = |name: &str| {
        model
            .targets
            .get(name)
            .is_some_and(|t| t.rung != Rung::Test)
    };
    for rule in &model.rules {
        if let RuleAction::Owner(owner) = &rule.action
            && is_unit(owner)
        {
            let why =
                format!("`{owner}` is a check unit, so it owns no path; give it `follows` instead");
            faults.push(fault(why, &rule.source));
        }
    }
    for (Name { name, source }, list) in named_in_edges(model) {
        if is_unit(name) {
            faults.push(fault(format!("`{name}` is a check unit, so no `{list}` may name it; it follows what the changes reach"), source));
        }
    }
}

/// One target's own shape: a test follows nothing, a default unit can be selected, and what covers
/// it runs on its rung.
fn target_shape(model: &Model, name: &str, t: &Target, faults: &mut Vec<Diagnostic>) {
    if let (Rung::Test, Some(first)) = (t.rung, t.follows.first()) {
        faults.push(fault(
            format!("`{name}` is a test target, so it follows nothing"),
            &first.source,
        ));
    }
    let unselectable = t.rung != Rung::Test
        && t.selection == SelectionKind::Default
        && t.follows.is_empty()
        && t.reads.is_empty();
    if unselectable {
        faults.push(fault(format!("`{name}` is a default check unit with no `follows` and no `reads`, so no change can select it"), &t.source));
    }
    for by in &t.covered_by {
        if model
            .targets
            .get(&by.name)
            .is_some_and(|b| b.rung != t.rung)
        {
            let why = format!(
                "`{}` runs on another rung than `{name}`, so it cannot cover it",
                by.name
            );
            faults.push(Diagnostic::error(&codes::select::BAD_COVER, why).at(by.source.clone()));
        }
    }
}

/// Every name in a group's or a target's `reaches`, or a group's `selects`, with the list's key.
fn named_in_edges(model: &Model) -> Vec<(&Name, &'static str)> {
    let groups = model.groups.values().flat_map(|g| match &g.edges {
        GroupEdges::Reaches(n) => n.iter().map(|n| (n, "reaches")).collect::<Vec<_>>(),
        GroupEdges::Selects(n) => n.iter().map(|n| (n, "selects")).collect(),
    });
    let targets = model
        .targets
        .values()
        .flat_map(|t| t.reaches.iter().map(|n| (n, "reaches")));
    groups.chain(targets).collect()
}
