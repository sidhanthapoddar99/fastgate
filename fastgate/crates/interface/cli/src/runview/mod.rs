//! What `run` and `times` share beyond selection: which targets a run takes and which it leaves
//! out, the project's home folder and ID, the slow-first order from history, the timings a run
//! records, and the run's output.

pub(crate) mod boundaries;
pub(crate) mod retained;

pub(crate) mod cache;
pub(crate) mod cached;
pub(crate) mod cap;
pub(crate) mod costs;
pub(crate) mod covered;
pub(crate) mod explain;
pub(crate) mod facts;
pub(crate) mod failure_output;
pub(crate) mod failures;
pub(crate) mod faults;
pub(crate) mod listed;
pub(crate) mod model;
pub(crate) mod not_asked;
pub(crate) mod order;
pub(crate) mod output;
pub(crate) mod overlap;
pub(crate) mod phases;
pub(crate) mod progress;
pub(crate) mod proof;
pub(crate) mod record;
pub(crate) mod reused;
pub(crate) mod settle;
pub(crate) mod skip_list;
pub(crate) mod stopped;
pub(crate) mod untested;
pub(crate) mod verdict;
pub(crate) mod waited;

use crate::frame::spec::Failure;
use crate::selection::{Times, unseen};
use clap::ArgMatches;
use fastgate_analytics::Reader;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use fastgate_run::machine::Seen;
use fastgate_run::session::Report;
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Plan, SelectionKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The targets a run takes, and those it leaves out with the reason.
#[derive(Clone)]
pub(crate) struct Picked {
    pub targets: Vec<String>,
    /// The starter consumes the index names before cloning or sharing this selection.
    pub(crate) tracked: Option<Vec<String>>,
    pub header: String,
    pub left_out: Vec<(String, String)>,
    pub selection: Option<fastgate_workspace::select::Outcome>,
    pub base: Option<String>,
    pub reasons: BTreeMap<String, Vec<fastgate_workspace::select::Reason>>,
    /// Those that the change reaches and that run only when somebody asks for them.
    pub(crate) asked: Vec<String>,
    pub(crate) rust_scopes: BTreeMap<String, fastgate_workspace::config::RustScope>,
    /// The files the change holds, relative to the project's folder, for runners to order by.
    pub(crate) changed: Vec<String>,
    /// Whether the run is over a change that holds Go source alone.
    pub(crate) only_go_source: bool,
    pub(crate) wide: Option<crate::selection::inputs::Wide>,
    /// What the change set warns of, such as an index flag that can hide an edit from it.
    pub(crate) warnings: Vec<Diagnostic>,
    /// What the selection found out about the files that Git does not list, over a change set.
    pub(crate) seen: Option<unseen::Seen>,
}

impl Picked {
    pub(crate) fn require_available_resources(&self, loaded: &Loaded) -> Result<(), Failure> {
        if loaded.project.resource.is_empty() {
            return Ok(());
        }
        for name in self
            .targets
            .iter()
            .flat_map(|n| loaded.config.execution_names(n))
        {
            let Some(run) = loaded.config.runs.get(name) else {
                continue;
            };
            if let Some(resource) = run.resources.first()
                && let Err(reason) = loaded.resource_shape(run)
            {
                let resource = loaded.shown(resource);
                let why = format!("target `{name}` needs resource `{resource}`, but {reason}.");
                return Err(Diagnostic::error(&code::CANNOT_START, why)
                    .next("fastgate config show --effective")
                    .into());
            }
        }
        Ok(())
    }
}

/// Every automatic test target in a whole test rung.
pub(crate) fn automatic_tests(loaded: &Loaded) -> impl Iterator<Item = &String> {
    automatic(loaded, fastgate_workspace::select::Rung::Test)
}

/// Every automatic target on `rung` that the test runner runs: on the test rung every test
/// target, and on the others their command units.
pub(crate) fn automatic(
    loaded: &Loaded,
    rung: fastgate_workspace::select::Rung,
) -> impl Iterator<Item = &String> {
    loaded
        .config
        .model
        .targets
        .iter()
        .filter_map(move |(name, target)| {
            (target.rung == rung
                && target.selection != SelectionKind::OptIn
                && loaded.config.runs.contains_key(name))
            .then_some(name)
        })
}

/// The most targets an unknown name is answered with. `fastgate plan` lists them all.
const MOST_NAMED: usize = 10;

/// Resolves `asked` against `known` check names: an exact match wins, or a short name without `.`
/// when exactly one `<boundary>.<name>` ends with it.
pub(crate) fn resolve_name(asked: &str, known: &[String]) -> fastgate_diag::Result<String> {
    if known.iter().any(|k| k == asked) {
        return Ok(asked.to_owned());
    }
    if !asked.contains('.') {
        let matches: Vec<&str> = known
            .iter()
            .filter(|k| k.split_once('.').is_some_and(|(_, own)| own == asked))
            .map(String::as_str)
            .collect();
        if let [only] = matches.as_slice() {
            return Ok((*only).to_owned());
        }
        if matches.len() > 1 {
            return Err(Diagnostic::error(
                &code::UNKNOWN_TARGET,
                format!("more than one check is named `{asked}`"),
            )
            .note(format!("name one of: {}", matches.join(", ")))
            .boxed());
        }
    }
    let mut d = Diagnostic::error(
        &code::UNKNOWN_TARGET,
        format!("no check is named `{asked}`"),
    );
    if let Some(close) = crate::frame::suggest::closest(asked, known) {
        d = d.note(format!("closest: {close}"));
    } else if known.len() <= MOST_NAMED {
        d = d.note(format!("the checks are: {}", known.join(", ")));
    }
    Err(d.boxed())
}

/// The targets named on the command line, each checked against the config.
pub(crate) fn named(loaded: &Loaded, names: &[String]) -> Result<Picked, Failure> {
    let known: Vec<String> = loaded.config.runs.keys().cloned().collect();
    let (mut resolved, mut faults) = (Vec::with_capacity(names.len()), Vec::new());
    for n in names {
        match resolve_name(n, &known) {
            Ok(name) => resolved.push(name),
            Err(d) => faults.push(*d),
        }
    }
    if !faults.is_empty() {
        return Err(Failure(faults));
    }
    let left_out = known
        .iter()
        .filter(|k| !resolved.contains(k))
        .map(|k| (k.clone(), "not named".to_owned()))
        .collect();
    // A name given twice runs once: two runs of one target in one run would share its log and
    // its row in the history.
    let mut seen = std::collections::BTreeSet::new();
    let targets: Vec<String> = resolved
        .into_iter()
        .filter(|n| seen.insert(n.clone()))
        .collect();
    Ok(Picked {
        header: match targets.len() {
            1 => "1 named check".to_owned(),
            n => format!("{n} named checks"),
        },
        targets,
        left_out,
        selection: None,
        base: None,
        reasons: BTreeMap::new(),
        rust_scopes: BTreeMap::new(),
        changed: Vec::new(),
        asked: Vec::new(),
        only_go_source: false,
        wide: None,
        warnings: Vec::new(),
        tracked: None,
        seen: None,
    })
}

/// The targets a plan runs, and every other target with why selection left it out.
pub(crate) fn from_plan(
    loaded: &Loaded,
    plan: &Plan,
    header: String,
    base: Option<String>,
) -> Picked {
    let targets: Vec<String> = plan.run_names().map(str::to_owned).collect();
    let mut left_out = Vec::new();
    for (name, t) in &loaded.config.model.targets {
        if targets.contains(name) {
            continue;
        }
        let why = match t.selection {
            SelectionKind::OptIn => "`when: asked`: runs only by name or with `fastgate run --all`",
            SelectionKind::Affected if base.is_none() => {
                "`when: change`: runs only when changes reach it"
            }
            _ => "the changes do not reach it",
        };
        left_out.push((name.clone(), why.to_owned()));
    }
    Picked {
        targets,
        header,
        left_out,
        selection: Some(plan.outcome),
        base,
        rust_scopes: BTreeMap::new(),
        changed: plan.paths.iter().map(|trace| trace.path.clone()).collect(),
        asked: asked(loaded, plan),
        only_go_source: false,
        wide: None,
        warnings: Vec::new(),
        tracked: None,
        seen: None,
        reasons: plan
            .run
            .iter()
            .map(|target| {
                (
                    target.name.clone(),
                    target.reasons.iter().take(8).cloned().collect(),
                )
            })
            .collect(),
    }
}

/// An identity shared by the history writer and readers even if the config was named via an alias.
pub(crate) fn canonical_worktree(root: &Path) -> fastgate_diag::Result<PathBuf> {
    root.canonicalize().map_err(|e| {
        Diagnostic::error(
            &fastgate_diag::codes::config::UNREADABLE,
            format!("cannot resolve the worktree {}: {e}", root.display()),
        )
        .at(fastgate_diag::Location::file(root))
        .into()
    })
}

/// The project's ID: `project.id`, or else the repository's shared git folder, so every worktree
/// of a repository shares one history.
pub(crate) fn project_id(loaded: &Loaded) -> Result<ProjectId, Failure> {
    project_id_with(loaded, || {
        let repo = fastgate_workspace::git::Repo::open_kept(&loaded.root)?;
        Ok(repo.common_dir()?)
    })
}

pub(crate) fn project_id_with(
    loaded: &Loaded,
    common_dir: impl FnOnce() -> Result<std::path::PathBuf, Failure>,
) -> Result<ProjectId, Failure> {
    project_id_of(loaded.config.project_id.as_deref(), common_dir)
}

/// The same from the `project.id` a project gives itself, for a caller without its config.
pub(crate) fn project_id_of(
    named: Option<&str>,
    common_dir: impl FnOnce() -> Result<std::path::PathBuf, Failure>,
) -> Result<ProjectId, Failure> {
    Ok(match named {
        Some(id) => ProjectId::explicit(id)?,
        None => ProjectId::from_git_common_dir(&common_dir()?),
    })
}

/// The home and the project's ID in it, for a command that only reads. `None` when there is no home
/// yet, or none that this build can read. `repo` saves opening the repository again.
pub(crate) fn kept_home(loaded: &Loaded, repo: Option<&Repo>) -> Option<(Home, ProjectId)> {
    let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
    let project = match repo {
        Some(repo) => project_id_with(loaded, || Ok(repo.common_dir()?)),
        None => project_id(loaded),
    };
    Some((home, project.ok()?))
}

/// The project's stored passes, notes and records there.
pub(crate) fn kept_results(loaded: &Loaded, repo: Option<&Repo>) -> Option<Results> {
    let (home, project) = kept_home(loaded, repo)?;
    Results::open_read_only(&home, &project).ok()
}

/// Lets Cargo's answers reach later commands through the project's cache folder in the home, once
/// a command has made the home. Anything that cannot be opened only leaves Cargo to be asked again.
pub(crate) fn keep_cargo_answers(
    loaded: &Loaded,
    common_dir: impl FnOnce() -> Result<std::path::PathBuf, Failure>,
) {
    static KEPT: std::sync::Once = std::sync::Once::new();
    if !KEPT.is_completed()
        && let Some(folder) = kept_share(
            loaded.config.project_id.as_deref(),
            CacheShare::Cargo,
            common_dir,
        )
    {
        KEPT.call_once(|| fastgate_lang_rust::cargo::keep_on_disk(folder));
    }
}

/// Lets the looks at a new checkout share one refreshed copy of its Git index in the same way. The
/// home is opened when a look needs it.
pub(crate) fn keep_indexes(loaded: &Loaded, repo: &Repo) {
    let (named, repo) = (loaded.config.project_id.clone(), repo.clone());
    let common_dir = move || Ok(repo.common_dir()?);
    let folder = move || kept_share(named.as_deref(), CacheShare::Index, &common_dir);
    fastgate_workspace::git::keep_indexes_in(folder, true);
}

/// The same for a command that writes nothing: it takes the copy that another one kept.
pub(crate) fn take_indexes(loaded: &Loaded, repo: &Repo) {
    let (named, repo) = (loaded.config.project_id.clone(), repo.clone());
    let folder = move || {
        let home = Home::existing(&fastgate_store::locate().ok()?).ok()??;
        let project = project_id_of(named.as_deref(), || Ok(repo.common_dir()?)).ok()?;
        let project = home.path(Area::Cache).join(project.folder_name());
        Some(project.join(CacheShare::Index.name()))
    };
    fastgate_workspace::git::keep_indexes_in(folder, false);
}

/// The folder of `share` in the home for the project that is `named` so, once a command has made
/// the home.
fn kept_share(
    named: Option<&str>,
    share: CacheShare,
    common_dir: impl FnOnce() -> Result<std::path::PathBuf, Failure>,
) -> Option<std::path::PathBuf> {
    let located = fastgate_store::locate().ok()?;
    if !located.path.join(fastgate_store::VERSION_FILE).is_file() {
        return None;
    }
    let project = project_id_of(named, common_dir).ok()?;
    let home = Home::open(&located).ok()?;
    Some(home.cache_dir(share, &project).ok()?.0)
}

/// The project's ID and its history open for reading, without creating a home: `None` when there
/// is no history yet.
pub(crate) fn history(loaded: &Loaded) -> Result<(ProjectId, Option<Reader>), Failure> {
    let located = fastgate_store::locate()?;
    let reader = fastgate_analytics::timings::open_reader_at(&located.path)?;
    Ok((project_id(loaded)?, reader))
}

/// Each named target's run times. History is a help, never a need: when it cannot be read, the
/// times are missing and the reason is a warning.
pub(crate) fn last_times<'a>(
    loaded: &Loaded,
    names: impl Iterator<Item = &'a str>,
) -> (Times, Vec<Diagnostic>) {
    let mut times = Times::new();
    let read = || -> Result<(), Failure> {
        let (project, Some(reader)) = history(loaded)? else {
            return Ok(());
        };
        for name in names {
            if let Some(s) =
                fastgate_analytics::timings::target_stats(&reader, project.as_str(), name)?
            {
                times.insert(name.to_owned(), s);
            }
        }
        Ok(())
    };
    match read() {
        Ok(()) => (times, Vec::new()),
        Err(Failure(ds)) => {
            let warnings = ds
                .into_iter()
                .map(|d| Diagnostic {
                    severity: Severity::Warning,
                    ..d
                })
                .collect();
            (Times::new(), warnings)
        }
    }
}

/// What the store expects of each target: the median time of its full runs and the case count of the
/// newest. A narrowed run is held against those with the same `filter` alone, because a few cases
/// say nothing of the whole target, nor it of them. History is a help, never a need: what cannot
/// be read is unknown.
pub(crate) fn expected(
    (home, project): (&Home, &ProjectId),
    (config, targets): (&fastgate_workspace::config::Config, &[String]),
    filter: Option<&str>,
) -> Vec<model::Planned> {
    let reader = fastgate_analytics::timings::open_reader(home)
        .ok()
        .flatten();
    targets
        .iter()
        .map(|name| {
            let read = |reader: &Reader| {
                let project = project.as_str();
                let stats =
                    fastgate_analytics::timings::narrowed_stats(reader, project, name, filter);
                let cases =
                    fastgate_analytics::timings::last_narrowed_count(reader, project, name, filter);
                (stats.ok().flatten(), cases.ok().flatten())
            };
            let (stats, cases) = reader.as_ref().map(read).unwrap_or_default();
            model::Planned {
                name: name.clone(),
                filter: filter.map(str::to_owned),
                median: stats.map(|s| std::time::Duration::from_secs_f64(s.p50_ms / 1000.0)),
                cases,
                needs: config.prerequisite_names(name),
            }
        })
        .collect()
}

pub(crate) fn managed_logs(
    loaded: &Loaded,
    home: &Home,
    named: Option<&Path>,
) -> Result<fastgate_store::logs::Activity, Failure> {
    use fastgate_store::logs::destination;
    let root = home.path(fastgate_store::Area::Logs);
    let refused = |error: std::io::Error, next| {
        Diagnostic::error(&code::CANNOT_START, error.to_string()).next(next)
    };
    if let Some(dir) = loaded.config.log.dir.as_deref() {
        destination(&root, dir, true)
            .map_err(|error| refused(error, "fastgate config explain log.dir"))?;
    }
    if let Some(named) = named {
        destination(&root, named, false)
            .and_then(|_| destination(&root, &named.with_extension("report.json"), false))
            .map_err(|error| refused(error, "fastgate run --help"))?;
    }
    fastgate_store::logs::Activity::start(&root)
        .map_err(|error| refused(error, "fastgate help home-folder").into())
}

/// A named log, a per-run folder in `[log].dir`, or the project's default log folder.
pub(crate) fn log_place(
    loaded: &Loaded,
    home: &Home,
    project: &ProjectId,
    run_id: &str,
    named: Option<&std::path::Path>,
    headless: bool,
) -> Option<Result<crate::frame::events::LogPlace, String>> {
    use crate::frame::events::LogPlace;
    let log = &loaded.config.log;
    if named.is_none() && !log.enabled && !headless {
        return None;
    }
    Some((|| {
        let area = fastgate_store::Area::Logs;
        let logs = home.path(area);
        let (project, _) = home.project_dir(area, project).map_err(|d| d.cause)?;
        let default = project.join("logs");
        let mut index = None;
        let place = match (named, log.dir.as_deref()) {
            (Some(path), _) => {
                index = Some(default.join(run_id));
                let path = fastgate_store::logs::destination(&logs, path, false)
                    .map_err(|error| error.to_string())?;
                LogPlace::named(&path)
            }
            (None, Some(dir)) if dir != default => {
                index = Some(default.join(run_id));
                let dir = fastgate_store::logs::destination(&logs, dir, true)
                    .map_err(|error| error.to_string())?;
                LogPlace::in_folder(&dir, run_id)
            }
            (None, _) => LogPlace::in_folder(&default, run_id),
        };
        let root = canonical_worktree(&loaded.root).map_err(|d| d.cause)?;
        Ok(place.history(&root, run_id, index).managed(logs))
    })())
}

/// The targets that `plan` has a reason for and leaves out, because they run by name alone.
fn asked(loaded: &Loaded, plan: &Plan) -> Vec<String> {
    let targets = &loaded.config.model.targets;
    let is_opt_in = |name: &&str| {
        let target = targets.get(*name);
        target.is_some_and(|target| target.selection == SelectionKind::OptIn)
    };
    plan.left_to_a_name()
        .filter(is_opt_in)
        .map(str::to_owned)
        .collect()
}

pub(crate) fn from_changed(loaded: &Loaded, made: crate::commands::plan::Made) -> Picked {
    let mut picked = from_plan(loaded, &made.plan, made.header, made.base);
    picked.rust_scopes = made.rust_scopes;
    picked.tracked = made.tracked;
    picked.only_go_source = made.only_go_source;
    picked.wide = made.wide;
    picked.warnings = made.warnings;
    picked.seen = made.seen;
    picked.rust_scopes.retain(|leaf, _| {
        let contains = |target: &String| {
            let run = &loaded.config.runs[target];
            matches!(&run.kind, fastgate_workspace::config::RunKind::Parts(parts) if parts.contains(leaf))
        };
        let runs = picked.targets.iter().filter(|target| contains(target));
        (picked.targets.contains(leaf) || runs.clone().next().is_some())
            // A direct recipe is checked against the whole pass at lookup. A
            // parent can add recipes that the leaf does not account for.
            && runs
                .into_iter()
                .all(|target| !loaded.config.has_prerequisites_for_leaf(leaf, Some(target)))
    });
    picked
}

/// The targets the command line names, or those `--changed` selects in `opened` by `sight`, or
/// every default target.
pub(crate) fn pick(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    m: &ArgMatches,
    sight: unseen::Sight<'_>,
) -> Result<Picked, Failure> {
    let names: Vec<String> = m
        .get_many::<String>("targets")
        .map(|v| v.cloned().collect())
        .unwrap_or_default();
    // A case has another ID under a target with parts than in the part itself, so the choice of
    // one case leaves every target that may hold it.
    let one_case = m.get_one::<String>("case").is_some();
    if m.get_flag("all") {
        let all: Vec<_> = loaded.config.runs.keys().cloned().collect();
        let mut picked = named(loaded, &all)?;
        picked.header = "every test in every boundary".into();
        if !one_case {
            covered::leave_out(loaded, &mut picked);
        }
        return Ok(picked);
    }
    let changed = m.get_one::<String>("changed").map(String::as_str);
    if !names.is_empty() {
        let _span = fastgate_base::trace::span("selection");
        let (mut picked, _typed) = boundaries::explicit(loaded, opened, &names, (changed, sight))?;
        if !one_case {
            covered::leave_out(loaded, &mut picked);
        }
        return Ok(picked);
    }
    choose(loaded, opened, changed, sight)
}

/// The targets `changed` selects in `opened`, which is opened only then, or every default target.
pub(crate) fn choose(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    changed: Option<&str>,
    sight: unseen::Sight<'_>,
) -> Result<Picked, Failure> {
    let compiled = &loaded.compiled;
    if let Some(reference) = changed {
        let made = crate::commands::plan::changed(
            loaded,
            reference,
            fastgate_workspace::select::Rung::Test,
            opened.repo()?,
            (None, sight),
        )?;
        return Ok(from_changed(loaded, made));
    }
    let _span = fastgate_base::trace::span("selection");
    let plan = fastgate_workspace::select::full(compiled)?;
    Ok(from_plan(loaded, &plan, "the full run".into(), None))
}

/// The entries of the list `key` of a report, none when it has no such list.
pub(crate) fn rows<'a>(
    doc: &'a serde_json::Value,
    key: &str,
) -> impl Iterator<Item = &'a serde_json::Value> + Clone + use<'a> {
    doc[key].as_array().into_iter().flatten()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum EmptyPlan {
    NoTests,
    IgnoredChanges,
    NothingChanged,
    NoTargets,
}

pub(crate) fn empty_tests(picked: &Picked, loaded: &Loaded) -> Option<EmptyPlan> {
    let empty = nothing_to_run(picked)?;
    Some(if loaded.config.model.has_tests() {
        empty
    } else {
        EmptyPlan::NoTests
    })
}

pub(crate) fn nothing_to_run(picked: &Picked) -> Option<EmptyPlan> {
    if !picked.targets.is_empty() {
        return None;
    }
    Some(match picked.selection {
        Some(fastgate_workspace::select::Outcome::AllIgnored) => EmptyPlan::IgnoredChanges,
        Some(fastgate_workspace::select::Outcome::NothingChanged) => EmptyPlan::NothingChanged,
        _ => EmptyPlan::NoTargets,
    })
}

pub(crate) fn early(picked: &Picked, empty: EmptyPlan, diags: &mut Vec<Diagnostic>) -> Report {
    use fastgate_run::session::NoWork;
    let (no_work, why) = match empty {
        EmptyPlan::NoTests => (Some(NoWork::NoTests), None),
        EmptyPlan::IgnoredChanges => (Some(NoWork::EveryChangeIgnored), None),
        EmptyPlan::NothingChanged => (
            None,
            Some("no path changed, so no check was selected".into()),
        ),
        EmptyPlan::NoTargets => (
            None,
            Some(format!(
                "no check was selected; {} left out, each named in left_out",
                picked.left_out.len()
            )),
        ),
    };
    if let Some(why) = why {
        diags.push(Diagnostic::error(
            &code::NOTHING_TO_CHECK,
            format!("{}: {why}", picked.header),
        ));
    }
    Report {
        no_work,
        targets: Vec::new(),
        filter: None,
        steps: Vec::new(),
        width: 0,
        queue: "none".into(),
        seen: Seen::default(),
        diagnostics: Vec::new(),
        stopped: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_with_no_target_never_passes_unless_every_path_was_ignored() {
        use fastgate_workspace::select::Outcome;
        let picked = |targets: Vec<String>, selection| Picked {
            targets,
            header: "h".into(),
            left_out: Vec::new(),
            selection,
            base: None,
            reasons: BTreeMap::new(),
            rust_scopes: BTreeMap::new(),
            changed: Vec::new(),
            asked: Vec::new(),
            only_go_source: false,
            wide: None,
            warnings: Vec::new(),
            tracked: None,
            seen: None,
        };
        assert_eq!(
            nothing_to_run(&picked(Vec::new(), Some(Outcome::AllIgnored))),
            Some(EmptyPlan::IgnoredChanges)
        );
        assert_eq!(
            nothing_to_run(&picked(Vec::new(), Some(Outcome::NothingChanged))),
            Some(EmptyPlan::NothingChanged)
        );
        assert_eq!(
            nothing_to_run(&picked(Vec::new(), None)),
            Some(EmptyPlan::NoTargets)
        );
        assert_eq!(
            nothing_to_run(&picked(vec!["t".into()], Some(Outcome::AllIgnored))),
            None
        );
    }
}
