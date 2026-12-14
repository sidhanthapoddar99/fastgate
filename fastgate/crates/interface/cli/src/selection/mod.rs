//! What `plan` and `check` share about selection: the config loaded and compiled, the tree check,
//! and a plan as text and as JSON.

pub(crate) mod inputs;
pub(crate) mod json;
pub(crate) mod missing;
pub(crate) mod text;

/// Each target's run times from the history, by name; a target with none is missing.
pub(crate) type Times = std::collections::BTreeMap<String, fastgate_analytics::timings::Stats>;

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, Location, codes};
use fastgate_workspace::config::{Config, LOCAL_FILE, Loaded, Reuse};
use fastgate_workspace::select::{Compiled, check_tree};

/// Loads the project's config with every warning, the environment's first, or the diagnostics that
/// stop the command, warnings included.
pub(crate) fn load(m: &ArgMatches) -> Result<Loaded, Failure> {
    let (options, mut warnings) = load_options(m)?;
    match fastgate_workspace::config::load(&options) {
        Ok(mut loaded) => {
            warnings.append(&mut loaded.warnings);
            loaded.warnings = warnings;
            // A run that reuses nothing takes no answer from mypy's cache either.
            if reuses_nothing(m, &loaded.config) {
                loaded.config.reuse = Reuse::Nothing;
                for check in loaded.config.checks.values_mut() {
                    check.unit.incremental = false;
                }
            }
            Ok(loaded)
        }
        Err(faults) => {
            warnings.splice(0..0, missing::name_projects(&options, faults));
            Err(Failure(warnings))
        }
    }
}

/// Whether the command answers nothing from an earlier run: `--no-cache` says so for one run, and
/// `[cache] reuse = false` for every run.
pub(crate) fn reuses_nothing(m: &ArgMatches, config: &Config) -> bool {
    config.reuse == Reuse::Nothing || matches!(m.try_get_one("no-cache"), Ok(Some(true)))
}

/// The rules measured against the files git tracks under the project root. Outside a git work
/// tree the measure cannot run, which is an error, because a check that could not run never
/// passes. The tracked inventory is also used for project advice.
pub(crate) fn tree(loaded: &Loaded, compiled: &Compiled) -> (Vec<Diagnostic>, Vec<String>) {
    let tracked = fastgate_workspace::git::Repo::open(&loaded.root).and_then(|r| r.tracked());
    match tracked {
        Ok(files) => (tree_with_tracked(loaded, compiled, &files), files),
        Err(d) => (
            vec![(*d).note(
                "the tree checks need the files git tracks: a rule that matches none, a rule that \
             never wins, a file no rule matches",
            )],
            Vec::new(),
        ),
    }
}

pub(crate) fn tree_with_tracked(
    loaded: &Loaded,
    compiled: &Compiled,
    files: &[String],
) -> Vec<Diagnostic> {
    let mut diagnostics = check_tree(compiled, files);
    if files.iter().any(|path| path == LOCAL_FILE) {
        diagnostics.push(
            Diagnostic::warning(
                &codes::config::TRACKED_LOCAL,
                format!("Git tracks {LOCAL_FILE}; keep it out of the index"),
            )
            .at(Location::file(loaded.root.join(LOCAL_FILE))),
        );
    }
    diagnostics
}
