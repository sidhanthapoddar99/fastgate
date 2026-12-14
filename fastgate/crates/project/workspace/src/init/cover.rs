//! The projects that a config forgot.

use super::tree::{folder, resolve, within};
use super::{Found, Target};
use crate::config::Loaded;
use crate::config::keys::target::{Runner, TargetDef};
use crate::select::model::{RuleAction, Rung};

/// One line for each found project that no target of the config runs and no rule ignores, so a
/// project added later is not missed in silence.
pub fn uncovered(found: &Found, loaded: &Loaded) -> Vec<String> {
    let defs = || loaded.project.target.values().map(|target| &target.value);
    let covered = |target: &Target| defs().any(|def| def.rung == Rung::Test && covers(def, target));
    let rules = &loaded.compiled.model().rules;
    let ignored = |target: &Target| {
        let rule = loaded.compiled.rules().first(&target.source);
        rule.is_some_and(|hit| matches!(rules[hit.rule].action, RuleAction::Ignore))
    };
    let missed = found
        .targets
        .iter()
        .filter(|target| !covered(target) && !ignored(target));
    let hint = |target: &Target| {
        format!(
            "`{}` has tests and no target covers it; `fastgate init --print` shows one",
            target.source
        )
    };
    missed.map(hint).collect()
}

/// Whether the config's target runs in the project's folder, or in one above it with the same
/// runner.
fn covers(def: &TargetDef, target: &Target) -> bool {
    let at = match (def.runner, &def.manifest) {
        (Runner::Rust, Some(manifest)) => folder(&manifest.value),
        (Runner::Cmake, _) => def.source.as_ref().map_or("", |source| &source.value),
        _ => def.cwd.as_ref().map_or("", |cwd| &cwd.value),
    };
    let at = resolve("", at).unwrap_or_default();
    at == target.at() || (def.runner == target.config.runner && within(target.at(), &at))
}
