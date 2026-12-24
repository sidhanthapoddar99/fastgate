//! What selects a unit that a run does not take selects the targets whose keys count that unit's
//! files too, or an edit would move their keys and start none of them: what runs the unit's work,
//! by `covered-by` or as a `parts` target, and the parts of a `parts` target that has the reason
//! for itself. A unit that is taken runs itself, so it hands nothing on.

use crate::select::model::{Model, Rung, SelectionKind};
use crate::select::plan::{Plan, Reason, Why};
use crate::select::rung::with_picks;
use std::collections::{BTreeMap, VecDeque};

/// What selects each unit, also one that runs by name alone.
pub(in crate::select) type Reasons = BTreeMap<String, Vec<Reason>>;

/// Whether a run of `rung` can take a unit: one of the `asked`, or else any but those that run by
/// name alone.
pub(in crate::select) fn takes<'a>(
    model: &'a Model,
    (rung, asked): (Rung, Option<&'a [String]>),
) -> impl Fn(&str) -> bool + 'a {
    move |name| {
        let joins = |selection| match asked {
            Some(asked) => asked.iter().any(|asked| asked == name),
            None => selection != SelectionKind::OptIn,
        };
        let target = model.targets.get(name);
        target.is_some_and(|t| t.rung == rung && joins(t.selection))
    }
}

/// `plan` with those of `all` that the run takes, after the rest handed on what selects them.
pub(in crate::select) fn taken(
    model: &Model,
    mut plan: Plan,
    mut all: Reasons,
    run: (Rung, Option<&[String]>),
) -> Plan {
    let takes = takes(model, run);
    let sole = |all: &Reasons, whole: &str, reason: &Reason| {
        let has = |part| all.get(part).is_some_and(|known| holds(known, reason));
        !model.parts.get(whole).into_iter().flatten().any(has)
    };
    let handed = hand_on(model, &mut all, &takes, &sole);
    if run.0 == Rung::Test {
        // So that no target is narrowed as if the path said nothing of it.
        for (name, path) in handed {
            plan.reached.entry(name).or_default().extend(path);
        }
    }
    let (picked, left) = all.into_iter().partition(|(name, _)| takes(name));
    plan.by_name = left;
    with_picks(model, plan, picked)
}

/// Hands the reasons of `all` on, and says who got one, and its path. `sole` says whether a
/// `parts` target has a reason that none of its parts gave it.
pub(in crate::select) fn hand_on(
    model: &Model,
    all: &mut Reasons,
    takes: &dyn Fn(&str) -> bool,
    sole: &dyn Fn(&Reasons, &str, &Reason) -> bool,
) -> Vec<(String, Option<String>)> {
    let mut next = VecDeque::new();
    for (name, reasons) in all.iter() {
        let own = |reason: &Reason| (name.clone(), reason.clone(), sole(all, name, reason));
        next.extend(reasons.iter().map(own));
    }
    let mut handed = Vec::new();
    while let Some((unit, reason, sole)) = next.pop_front() {
        let taken = takes(&unit);
        let target = model.targets.get(&unit).filter(|_| !taken);
        let covers = target.into_iter().flat_map(|target| &target.covered_by);
        let covers = covers.map(|by| (by.name.as_str(), true));
        let wholes = model.run_as(&unit).skip(1).filter(|_| !taken);
        let wholes = wholes.map(|whole| (whole, false));
        let parts = model.parts.get(&unit).filter(|_| sole);
        let parts = parts.into_iter().flatten();
        let parts = parts.map(|part| (part.as_str(), true));
        for (name, sole) in covers.chain(wholes).chain(parts) {
            let known = all.entry(name.to_owned()).or_default();
            if holds(known, &reason) {
                continue;
            }
            let mut reason = reason.clone();
            if let Why::Owner { via, .. } | Why::Selects { via, .. } = &mut reason.why {
                via.push(name.to_owned());
            }
            known.push(reason.clone());
            handed.push((name.to_owned(), reason.path.clone()));
            if !taken {
                next.push_back((name.to_owned(), reason, sole));
            }
        }
    }
    handed
}

/// Whether a unit with these reasons runs for `reason` already: one for the same path, or the same.
fn holds(known: &[Reason], reason: &Reason) -> bool {
    known.iter().any(|known| match &reason.path {
        Some(_) => known.path == reason.path,
        None => known == reason,
    })
}
