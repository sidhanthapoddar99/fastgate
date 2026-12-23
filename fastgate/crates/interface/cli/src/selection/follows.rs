//! A check unit with its own `follows` list no longer follows its boundary. That is what the config
//! says, but a run that leaves the unit out after an edit in its own boundary has to say so.

use super::boundaries;
use fastgate_diag::{Diagnostic, codes::lint::UNIT_NOT_FOLLOWED};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Plan, Rung, SelectionKind};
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

/// Whether a change can pass over a unit of `rung` in its own boundary.
pub(crate) fn may_pass_over(loaded: &Loaded, rung: Rung) -> bool {
    rung != Rung::Test && apart(loaded, rung).next().is_some()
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
                    "`{name}` did not run for `{path}`, a file of its own boundary, because its \
                     `follows` replaces the boundary. Add \"{boundary}\" to `follows` to run it \
                     for such a change"
                )),
            ))
        })
        .collect()
}
