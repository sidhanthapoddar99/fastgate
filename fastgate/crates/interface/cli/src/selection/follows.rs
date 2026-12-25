//! A check unit with its own `follows` list no longer follows its boundary. That is what the config
//! says, but a run that leaves the unit out after an edit in its own boundary has to say so.

use super::boundaries;
use fastgate_diag::{Diagnostic, codes::lint::UNIT_NOT_FOLLOWED};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Plan, RuleAction, Rung, SelectionKind};
use std::collections::BTreeSet;

/// The automatic units of `rung` whose own `follows` leaves out their boundary, each with it.
fn apart(loaded: &Loaded, rung: Rung) -> impl Iterator<Item = (&str, &str)> {
    let targets = loaded.config.model.targets.iter();
    targets
        .filter(move |(_, unit)| unit.rung == rung && unit.selection != SelectionKind::OptIn)
        .filter_map(|(name, unit)| {
            let boundary = boundaries::of(loaded, name)?;
            let follows = unit.follows.iter().any(|follow| follow.name == boundary);
            (!follows).then_some((name.as_str(), boundary))
        })
}

/// Whether a change of `paths` can pass over a unit of `rung` in its own boundary, when the units
/// `picked` run. The rules of the config answer that, so nobody has to read a tool's graph.
pub(crate) fn may_pass_over<'p>(
    loaded: &Loaded,
    rung: Rung,
    paths: impl Iterator<Item = &'p str>,
    picked: &[String],
) -> bool {
    if rung == Rung::Test {
        return false;
    }
    let mut left = apart(loaded, rung)
        .filter(|(name, _)| !picked.iter().any(|one| one == name))
        .map(|(_, boundary)| boundary)
        .peekable();
    if left.peek().is_none() {
        return false;
    }
    let left: BTreeSet<&str> = left.collect();
    let rules = &loaded.compiled.model().rules;
    let mut paths = paths;
    paths.any(|path| {
        let hits = loaded.compiled.rules().hits(path);
        hits.iter().any(|hit| {
            matches!(&rules[hit.rule].action, RuleAction::Owner(owner) if left.contains(owner.as_str()))
        })
    })
}

/// A warning for each unit that `plan`, a plan of `rung`, leaves out although a changed path
/// belongs to its boundary.
pub(crate) fn passed_over(loaded: &Loaded, plan: &Plan, rung: Rung) -> Vec<Diagnostic> {
    if rung == Rung::Test {
        return Vec::new();
    }
    let covered = plan.covered.iter().map(|c| c.target.name.as_str());
    let picked: BTreeSet<&str> = plan.run_names().chain(covered).collect();
    apart(loaded, rung)
        .filter(|(name, _)| !picked.contains(name))
        .filter_map(|(name, boundary)| {
            let path = plan.reached.get(boundary)?.first()?;
            let redactor = fastgate_run::session::run_redactor(&loaded.config, None);
            Some(Diagnostic::warning(
                &UNIT_NOT_FOLLOWED,
                redactor.apply(&format!(
                    "`{name}` did not run for `{path}`, a file of its own boundary, because the \
                     old config key `follows` replaces the boundary. Add \"{boundary}\" to \
                     `follows` to run it for such a change"
                )),
            ))
        })
        .collect()
}
