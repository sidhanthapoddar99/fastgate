//! What `run` and `times` share beyond selection: which targets a run takes and which it leaves
//! out, the project's home folder and ID, the slow-first order from history, the timings a run
//! records, and the run's output.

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
pub(crate) mod kinds;
pub(crate) mod listed;
pub(crate) mod model;
pub(crate) mod narrowed;
pub(crate) mod not_asked;
pub(crate) mod order;
pub(crate) mod output;
pub(crate) mod overlap;
pub(crate) mod phases;
pub(crate) mod progress;
pub(crate) mod proof;
pub(crate) mod record;
pub(crate) mod retained;
pub(crate) mod reused;
pub(crate) mod settle;
pub(crate) mod skip_list;
pub(crate) mod stopped;
pub(crate) mod untested;
pub(crate) mod verdict;
pub(crate) mod waited;

use crate::frame::spec::Failure;
use crate::selection::{Times, asked::Asked, step::Step, unseen};
use fastgate_analytics::Reader;
use fastgate_cache::ordinary::Results;
use fastgate_diag::{Diagnostic, Severity, codes::run as code};
use fastgate_run::machine::Seen;
use fastgate_run::session::Report;
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Plan, Rung, SelectionKind};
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
    /// What the command line left out of a whole run, for the report's last line.
    pub(crate) narrowed: Option<narrowed::Narrowed>,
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
        left_out: Vec::new(),
        narrowed: None,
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

/// The targets a plan runs.
fn from_plan(loaded: &Loaded, plan: &Plan, header: String, base: Option<String>) -> Picked {
    let targets: Vec<String> = plan.run_names().map(str::to_owned).collect();
    Picked {
        targets,
        header,
        left_out: Vec::new(),
        narrowed: None,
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

/// Each target's median time over its latest five complete runs and the newest case count.
/// A narrowed run is held against those with the same `filter` alone, because a few cases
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

/// What the changes reach of the checks that `asked` takes.
pub(crate) fn from_changed(
    loaded: &Loaded,
    asked: &Asked,
    made: crate::commands::plan::Made,
) -> Picked {
    let mut picked = from_plan(loaded, &made.plan, made.header, made.base);
    if let Some(names) = &asked.names {
        picked.asked.retain(|name| names.asked.contains(name));
    }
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
    narrowed::tell(loaded, asked, &mut picked);
    picked
}

/// The tests that `asked` takes in `opened`, or the commands of the one other kind it names. The
/// changes narrow them by `sight`.
pub(crate) fn pick(
    loaded: &Loaded,
    opened: &crate::commands::queue::project::Checkout,
    asked: &Asked,
    sight: unseen::Sight<'_>,
) -> Result<Picked, Failure> {
    let names = taken(loaded, asked, &asked.steps)?;
    let Some(reference) = &asked.since else {
        let _span = fastgate_base::trace::span("selection");
        return whole(loaded, asked, &names);
    };
    let made = crate::commands::plan::changed(
        loaded,
        reference,
        &[Rung::Test],
        opened.repo()?,
        (asked.names.is_some().then_some(&names[..]), sight),
    )?;
    Ok(from_changed(loaded, asked, made))
}

/// The names of the checks that `asked` takes on `steps`. A project whose every test waits for its
/// name is told so, because a run of none of them would read as a pass.
pub(crate) fn taken(
    loaded: &Loaded,
    asked: &Asked,
    steps: &[Step],
) -> Result<Vec<String>, Failure> {
    let on = steps.iter().flat_map(|step| asked.on(loaded, *step));
    let names: Vec<String> = on.cloned().collect();
    if names.is_empty() && steps == [Step::Test] && loaded.config.model.has_tests() {
        return Err(Diagnostic::error(
            &fastgate_diag::codes::select::NO_DEFAULT_TARGETS,
            "the project has no test that runs without being asked for",
        )
        .into());
    }
    Ok(names)
}

/// All of `names`, which `asked` takes, with no change to narrow them.
pub(crate) fn whole(loaded: &Loaded, asked: &Asked, names: &[String]) -> Result<Picked, Failure> {
    let mut picked = named(loaded, names)?;
    picked.header = match (&asked.names, asked.everything) {
        (Some(_), _) => picked.header,
        (None, true) => "every test in every boundary".into(),
        (None, false) => "every test".into(),
    };
    picked.asked = match &asked.names {
        Some(names) => names.asked.clone(),
        None => left_to_a_name(loaded, &picked.targets),
    };
    narrowed::tell(loaded, asked, &mut picked);
    Ok(picked)
}

/// The tests with `when: asked` that a run of `targets` leaves out.
fn left_to_a_name(loaded: &Loaded, targets: &[String]) -> Vec<String> {
    let run = targets.iter().map(String::as_str);
    let left = crate::selection::opt_in::by_name_alone(loaded, run).into_iter();
    let left = left.filter(|(_, target)| target.rung == Rung::Test);
    left.map(|(name, _)| name.clone()).collect()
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
        EmptyPlan::NothingChanged => (Some(NoWork::NothingChanged), None),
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
            narrowed: None,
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
