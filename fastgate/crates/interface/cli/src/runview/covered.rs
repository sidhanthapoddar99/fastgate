//! The targets of a selection by name whose work another target of it does too. A boundary and
//! `--all` hold every target, so they can hold a target with parts and each of its parts.

use super::Picked;
use fastgate_workspace::config::{Loaded, RunKind};
use std::collections::BTreeMap;

/// Leaves out each target that another one of the selection runs as a part. A name on the command
/// line gives way too, because the other one runs it whole.
pub(crate) fn leave_out(loaded: &Loaded, picked: &mut Picked) {
    let config = &loaded.config;
    // A target with parts is never a part, so the one that covers here always runs.
    let gone: BTreeMap<_, _> = picked
        .targets
        .iter()
        .filter_map(|parent| match &config.runs[parent].kind {
            RunKind::Parts(parts) => Some(parts.iter().map(move |part| (part, parent))),
            _ => None,
        })
        .flatten()
        .filter(|(part, _)| picked.targets.contains(part))
        .map(|(part, parent)| (part.clone(), parent.clone()))
        .collect();
    if gone.is_empty() {
        return;
    }
    picked.targets.retain(|name| !gone.contains_key(name));
    let targets = &picked.targets;
    picked.rust_scopes.retain(|leaf, _| {
        let runs = |target: &String| config.execution_names(target).any(|name| name == leaf);
        !gone.contains_key(leaf) || targets.iter().any(runs)
    });
    let why = gone.into_iter().map(|(name, by)| {
        let why = format!("covered by {by}");
        (name, why)
    });
    picked.left_out.extend(why);
    picked.left_out.sort();
}
