//! What `plan` and `check` share about selection: the config loaded and compiled, the tree check,
//! and a plan as text and as JSON.

pub(crate) mod boundaries;
pub(crate) mod inputs;
pub(crate) mod json;
pub(crate) mod missing;
pub(crate) mod opt_in;
mod private;
pub(crate) mod text;
pub(crate) mod unseen;

/// Each target's run times from the history, by name; a target with none is missing.
pub(crate) type Times = std::collections::BTreeMap<String, fastgate_analytics::timings::Stats>;

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{Config, Loaded, Reuse};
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

/// A gate checks `bun check` units with no state, so each gate pass has a full check behind it,
/// and a pass checked with state, which is keyed apart, never answers one.
pub(crate) fn cold(loaded: &mut Loaded) {
    for check in loaded.config.checks.values_mut() {
        if check.unit.tool == fastgate_workspace::check::Tool::BunCheck {
            check.unit.incremental = false;
        }
    }
}

/// Whether the command answers nothing from an earlier run: `--no-cache` says so for one run, and
/// `[cache] reuse = false` for every run.
pub(crate) fn reuses_nothing(m: &ArgMatches, config: &Config) -> bool {
    config.reuse == Reuse::Nothing || matches!(m.try_get_one("no-cache"), Ok(Some(true)))
}

/// Runs each `tsc` unit as `bun check` where Bun 1.5 or later is found for it, unless the project
/// keeps tsc. A unit that stays on tsc says why, and a Bun unit says where its parity with tsc is
/// weakest. A setup that neither checks right stops the command.
pub(crate) fn checkers(loaded: &mut Loaded) -> Result<(), Failure> {
    use fastgate_diag::codes::lint::TYPESCRIPT_CHECKER;
    use fastgate_lint::tools::js::checker::{Choice, choose};
    if loaded.config.keeps_tsc {
        return Ok(());
    }
    let incremental = loaded.config.reuse != Reuse::Nothing;
    let mut stops = Vec::new();
    let tsc = |check: &&mut fastgate_workspace::config::Check| {
        check.unit.tool == fastgate_workspace::check::Tool::Tsc
    };
    for (name, check) in loaded.config.checks.iter_mut().filter(|(_, c)| tsc(c)) {
        let say =
            |text: String| Diagnostic::warning(&TYPESCRIPT_CHECKER, format!("`{name}`: {text}"));
        match choose(&check.unit, &loaded.root) {
            Choice::Bun { unit, notes } => {
                check.unit = unit;
                check.unit.incremental = incremental;
                loaded.warnings.extend(notes.into_iter().map(say));
            }
            Choice::Tsc(Some(why)) => loaded.warnings.push(say(format!("checks with tsc: {why}"))),
            Choice::Tsc(None) => {}
            Choice::Stop(why) => stops.push(Diagnostic::error(
                &TYPESCRIPT_CHECKER,
                format!("`{name}` cannot be checked: {why}"),
            )),
        }
    }
    if stops.is_empty() {
        Ok(())
    } else {
        Err(Failure(stops))
    }
}

/// The rules measured against the files git tracks under the project root. Outside a git work
/// tree the measure cannot run, which is an error, because a check that could not run never
/// passes. The tracked inventory is also used for project advice.
pub(crate) fn tree(loaded: &Loaded, compiled: &Compiled) -> (Vec<Diagnostic>, Vec<String>) {
    let read = || -> fastgate_diag::Result<_> {
        let repo = fastgate_workspace::git::Repo::open(&loaded.root)?;
        let files = repo.tracked()?;
        let unignored = private::unignored(loaded, &repo, &files)?;
        Ok((files, unignored))
    };
    match read() {
        Ok((files, unignored)) => {
            let mut diagnostics = tree_with_tracked(loaded, compiled, &files);
            diagnostics.extend(unignored);
            (diagnostics, files)
        }
        Err(d) => (
            vec![(*d).note(
                "the tree checks need the files git tracks: a rule that matches none, a rule that \
             never wins, tracked files missing from boundaries",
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
    diagnostics.extend(private::tracked(loaded, files));
    diagnostics
}
