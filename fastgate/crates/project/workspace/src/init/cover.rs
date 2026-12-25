//! The projects that a config forgot.

use super::tree::{folder, resolve, within};
use super::{Found, Part};
use crate::config::Loaded;
use crate::config::keys::target::{Runner, TargetDef};
use crate::select::model::Rung;
use std::path::Path;

/// One line for each found project with tests that no check of the config runs and `.fastignore` keeps,
/// so a project added later is not missed in silence.
pub fn uncovered(found: &Found, loaded: &Loaded) -> Vec<String> {
    let defs = || loaded.project.target.values().map(|target| &target.value);
    let covered = |part: &Part, runner: Runner| {
        defs().any(|def| def.rung == Rung::Test && covers(def, part, runner))
    };
    let left_out = &loaded.compiled.model().fastignore;
    let ignored = |part: &Part| left_out.skips(Path::new(&part.source), false);
    let missed = found.parts.iter().filter(|part| {
        let tested = part.runner.map(|runner| covered(part, runner));
        tested == Some(false) && !ignored(part)
    });
    let hint = |part: &Part| {
        format!(
            "`{}` has tests and no boundary covers them; `fastgate init --print` shows one",
            part.source
        )
    };
    missed.map(hint).collect()
}

/// Whether the config's check runs in the project's folder, or in one above it with the same
/// runner.
fn covers(def: &TargetDef, part: &Part, runner: Runner) -> bool {
    let at = match (def.runner, &def.manifest) {
        (Runner::Rust, Some(manifest)) => folder(&manifest.value),
        (Runner::Cmake, _) => def.source.as_ref().map_or("", |source| &source.value),
        _ => def.cwd.as_ref().map_or("", |cwd| &cwd.value),
    };
    let at = resolve("", at).unwrap_or_default();
    at == part.at() || (def.runner == runner && within(part.at(), &at))
}
