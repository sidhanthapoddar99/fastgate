//! The targets of a selection by name whose work another target of it does too. A boundary and
//! `--all` hold every target, so they can hold a target with parts and each of its parts.

use super::Picked;
use fastgate_workspace::config::{Loaded, RunKind};
use fastgate_workspace::select::covered;
use std::collections::BTreeMap;

/// Leaves out each target that another one of the selection covers: one in its `covered-by`, or
/// one it is a part of. A target in `typed`, the names on the command line, gives way only to the
/// target it is a part of, which runs it whole.
pub(crate) fn leave_out(loaded: &Loaded, picked: &mut Picked, typed: &[String]) {
    let config = &loaded.config;
    let stays = |name: &str| typed.iter().any(|typed| typed == name);
    let mut gone = covered(&config.model, &picked.targets, &stays);
    picked.targets.retain(|name| !gone.contains_key(name));
    // A target with parts is never a part, so the one that covers here always runs.
    let parts: BTreeMap<_, _> = picked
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
    picked.targets.retain(|name| !parts.contains_key(name));
    gone.extend(parts);
    if gone.is_empty() {
        return;
    }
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
