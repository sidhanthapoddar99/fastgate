//! What `plan` and `check` share about selection: the config loaded and compiled, the tree check,
//! and a plan as text and as JSON.

pub(crate) mod boundaries;
mod counted;
pub(crate) mod follows;
pub(crate) mod inputs;
pub(crate) mod json;
pub(crate) mod missing;
pub(crate) mod not_green;
pub(crate) mod older;
pub(crate) mod opt_in;
mod private;
pub(crate) mod readers;
pub(crate) mod resources;
pub(crate) mod text;
pub(crate) mod unseen;

/// Each target's run times from the history, by name; a target with none is missing.
pub(crate) type Times = std::collections::BTreeMap<String, fastgate_analytics::timings::Stats>;

use crate::commands::load_args::load_options;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::load::Enter;
use fastgate_workspace::config::{Config, Loaded, Reuse};
use fastgate_workspace::select::{Compiled, Pattern, check_tree};

/// Loads the project's config with every warning, the environment's first, or the diagnostics that
/// stop the command, warnings included.
pub(crate) fn load(m: &ArgMatches) -> Result<Loaded, Failure> {
    load_entering(m, Enter::NOTHING)
}

pub(crate) fn load_entering(
    m: &ArgMatches,
    enter: Enter,
) -> Result<Loaded, Failure> {
    let (options, mut warnings) = load_options(m)?;
    match fastgate_workspace::config::load::after_environment(&options, enter) {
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

/// What [`checkers`] chose: the notes to show, and each picked TypeScript unit's checker, with
/// the Bun's path and where it came from, for the report and `fastgate why`. A unit whose checker
/// nothing verified, such as an explicit `bun-check` or a tsc the project keeps, is named as
/// configured.
#[derive(Default)]
pub(crate) struct Chosen {
    pub(crate) notes: Vec<Diagnostic>,
    pub(crate) checkers: std::collections::BTreeMap<String, String>,
}

/// Runs each `tsc` unit among `picked` as `bun check` where Bun 1.5 or later is found for it,
/// unless the project keeps tsc. A unit that stays on tsc says why, and a Bun unit says where its
/// parity with tsc is weakest. A setup that neither checks right stops the command, an explicit
/// `bun-check` unit included. Only the units a command checks are asked about, so an unrelated
/// unit neither stops it nor makes it wait.
pub(crate) fn checkers(loaded: &mut Loaded, picked: &[String]) -> Result<Chosen, Failure> {
    use fastgate_diag::codes::lint::TYPESCRIPT_CHECKER;
    use fastgate_lint::tools::js::checker::{Choice, choose, configured, refused};
    use fastgate_workspace::check::Tool;
    let keeps_tsc = loaded.config.keeps_tsc;
    let incremental = loaded.config.reuse != Reuse::Nothing;
    let (mut chosen, mut stops) = (Chosen::default(), Vec::new());
    let stop = |name: &str, why: String| {
        Diagnostic::error(
            &TYPESCRIPT_CHECKER,
            format!("`{name}` cannot be checked: {why}"),
        )
    };
    for name in picked {
        let Some(check) = loaded.config.checks.get_mut(name) else {
            continue;
        };
        let say =
            |text: String| Diagnostic::warning(&TYPESCRIPT_CHECKER, format!("`{name}`: {text}"));
        let checker = match check.unit.tool {
            Tool::BunCheck => match refused(&check.unit, &loaded.root) {
                Some(why) => {
                    stops.push(stop(name, why));
                    continue;
                }
                None => configured(&check.unit, &loaded.root),
            },
            Tool::Tsc => match choose(&check.unit, &loaded.root, keeps_tsc) {
                Choice::Bun { unit, notes, from } => {
                    let bun = unit.executable.clone().unwrap_or_default();
                    let checker = format!("bun check {} ({bun}, from {from})", unit.version);
                    check.unit = *unit;
                    check.unit.incremental = incremental;
                    chosen.notes.extend(notes.into_iter().map(say));
                    checker
                }
                Choice::Tsc(Some(why)) => {
                    chosen.notes.push(say(format!("checks with tsc: {why}")));
                    format!("{}, because {why}", configured(&check.unit, &loaded.root))
                }
                Choice::Tsc(None) => {
                    let tsc = configured(&check.unit, &loaded.root);
                    format!("{tsc}; the project keeps tsc")
                }
                Choice::Stop(why) => {
                    stops.push(stop(name, why));
                    continue;
                }
            },
            _ => continue,
        };
        chosen.checkers.insert(name.clone(), checker);
    }
    if stops.is_empty() {
        Ok(chosen)
    } else {
        Err(Failure(stops))
    }
}

/// The rules measured against the files git tracks under the project root. Outside a git work
/// tree the measure cannot run, which is an error, because a check that could not run never
/// passes. The tracked inventory is also used for project advice.
pub(crate) fn tree(loaded: &Loaded, compiled: &Compiled) -> (Vec<Diagnostic>, Vec<String>) {
    let read = || -> fastgate_diag::Result<_> {
        let repo = fastgate_workspace::git::Repo::open_kept(&loaded.root)?;
        // The one listing that the note of a new file reads after this.
        repo.listing()?;
        let files = repo.tracked_on_disk()?;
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
    let recipes = &loaded.config.recipes;
    let made = |target: &str, glob: &Pattern| recipes.made(target).may_match(glob);
    let mut diagnostics = check_tree(compiled, files, &made);
    diagnostics.extend(private::tracked(loaded, files));
    diagnostics
}
