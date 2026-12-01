//! What `run` and `times` share beyond selection: which targets a run takes and which it leaves
//! out, the project's home folder and ID, the slow-first order from history, the timings a run
//! records, and the run's output.

pub(crate) mod retained;

pub mod cache;
pub mod cap;
pub mod explain;
pub mod failures;
pub mod model;
pub mod output;
pub mod progress;
pub mod record;
mod stopped;
pub mod verdict;

use crate::frame::spec::Failure;
use crate::selection::Times;
use clap::ArgMatches;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, Severity, codes::run as code};
use fast_gate_home::{Home, ProjectId, Reader};
use fast_gate_run::CaseId;
use fast_gate_run::machine::Seen;
use fast_gate_run::session::Report;
use fast_gate_select::{Plan, SelectionKind};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How many of a target's slowest known cases start first.
pub const SLOW_FIRST: usize = 100;

/// The targets a run takes, and those it leaves out with the reason.
pub struct Picked {
    pub targets: Vec<String>,
    pub header: String,
    pub left_out: Vec<(String, String)>,
    pub selection: Option<fast_gate_select::Outcome>,
    pub base: Option<String>,
    pub reasons: BTreeMap<String, Vec<fast_gate_select::Reason>>,
}

/// The targets named on the command line, each checked against the config.
pub fn named(loaded: &Loaded, names: &[String]) -> Result<Picked, Failure> {
    let known: Vec<String> = loaded.config.runs.keys().cloned().collect();
    let mut faults = Vec::new();
    for n in names.iter().filter(|n| !known.contains(n)) {
        let mut d = Diagnostic::error(&code::UNKNOWN_TARGET, format!("no target is named `{n}`"));
        if let Some(close) = crate::frame::suggest::closest(n, &known) {
            d = d.note(format!("closest: {close}"));
        }
        faults.push(d);
    }
    if !faults.is_empty() {
        return Err(Failure(faults));
    }
    let left_out = known
        .iter()
        .filter(|k| !names.contains(k))
        .map(|k| (k.clone(), "not named".to_owned()))
        .collect();
    // A name given twice runs once: two runs of one target in one run would share its log and
    // its row in the history.
    let mut seen = std::collections::BTreeSet::new();
    let targets: Vec<String> = names.iter().filter(|n| seen.insert(*n)).cloned().collect();
    Ok(Picked {
        header: format!("{} named target(s)", targets.len()),
        targets,
        left_out,
        selection: None,
        base: None,
        reasons: BTreeMap::new(),
    })
}

/// The targets a plan runs, and every other target with why selection left it out.
pub fn from_plan(loaded: &Loaded, plan: &Plan, header: String, base: Option<String>) -> Picked {
    let targets: Vec<String> = plan.run_names().map(str::to_owned).collect();
    let mut left_out = Vec::new();
    for (name, t) in &loaded.config.model.targets {
        if targets.contains(name) {
            continue;
        }
        let why = if let Some(c) = plan.covered.iter().find(|c| &c.target.name == name) {
            format!("covered by {}", c.by)
        } else {
            match t.selection {
                SelectionKind::OptIn => "opt-in: runs only by name".to_owned(),
                SelectionKind::Affected if base.is_none() => {
                    "affected: runs only when changes reach it".to_owned()
                }
                _ => "the changes do not reach it".to_owned(),
            }
        };
        left_out.push((name.clone(), why));
    }
    Picked {
        targets,
        header,
        left_out,
        selection: Some(plan.outcome),
        base,
        reasons: plan
            .run
            .iter()
            .chain(plan.covered.iter().map(|covered| &covered.target))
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
pub(crate) fn canonical_worktree(root: &Path) -> fast_gate_diag::Result<PathBuf> {
    root.canonicalize().map_err(|e| {
        Diagnostic::error(
            &fast_gate_diag::codes::config::UNREADABLE,
            format!("cannot resolve the worktree {}: {e}", root.display()),
        )
        .at(fast_gate_diag::Location::file(root))
        .into()
    })
}

/// The project's ID: `project.id`, or else the repository's shared git folder, so every worktree
/// of a repository shares one history.
pub fn project_id(loaded: &Loaded) -> Result<ProjectId, Failure> {
    project_id_with(loaded, || {
        let repo = fast_gate_git::Repo::open(&loaded.root)?;
        Ok(repo.common_dir()?)
    })
}

pub(crate) fn project_id_with(
    loaded: &Loaded,
    common_dir: impl FnOnce() -> Result<std::path::PathBuf, Failure>,
) -> Result<ProjectId, Failure> {
    Ok(match &loaded.config.project_id {
        Some(id) => ProjectId::explicit(id)?,
        None => ProjectId::from_git_common_dir(&common_dir()?),
    })
}

/// The open home, created on first use, and the project's ID.
pub fn home_and_project(loaded: &Loaded) -> Result<(Home, ProjectId), Failure> {
    let home = Home::open(&fast_gate_home::locate()?)?;
    Ok((home, project_id(loaded)?))
}

/// The project's ID and its history open for reading, without creating a home: `None` when there
/// is no history yet.
pub fn history(loaded: &Loaded) -> Result<(ProjectId, Option<Reader>), Failure> {
    let located = fast_gate_home::locate()?;
    let reader = fast_gate_timings::open_reader_at(&located.path)?;
    Ok((project_id(loaded)?, reader))
}

/// Each named target's run times. History is a help, never a need: when it cannot be read, the
/// times are missing and the reason is a warning.
pub fn last_times<'a>(
    loaded: &Loaded,
    names: impl Iterator<Item = &'a str>,
) -> (Times, Vec<Diagnostic>) {
    let mut times = Times::new();
    let read = || -> Result<(), Failure> {
        let (project, Some(reader)) = history(loaded)? else {
            return Ok(());
        };
        for name in names {
            if let Some(s) = fast_gate_timings::target_stats(&reader, project.as_str(), name)? {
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

/// What the store expects of each target: its median time and its newest full run's case count.
/// History is a help, never a need: what cannot be read is unknown.
pub fn expected(home: &Home, project: &ProjectId, targets: &[String]) -> Vec<model::Planned> {
    let reader = fast_gate_timings::open_reader(home).ok().flatten();
    targets
        .iter()
        .map(|name| {
            let read = |reader: &Reader| {
                let stats = fast_gate_timings::target_stats(reader, project.as_str(), name);
                let cases = fast_gate_timings::last_case_count(reader, project.as_str(), name);
                (stats.ok().flatten(), cases.ok().flatten())
            };
            let (stats, cases) = reader.as_ref().map(read).unwrap_or_default();
            model::Planned {
                name: name.clone(),
                median: stats.map(|s| std::time::Duration::from_secs_f64(s.p50_ms / 1000.0)),
                cases,
            }
        })
        .collect()
}

/// Where this run's log goes: `--log`'s file, or a new folder named by the run's ID in `[log]
/// dir`, or else in `logs/` of the project's runs folder in the home. `None` when the log is off
/// and the run is not headless, because a headless run's log is its only output.
pub fn log_place(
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
        let (runs, _) = home
            .project_dir(fast_gate_home::Area::Runs, project)
            .map_err(|d| d.cause)?;
        let default = runs.join("logs");
        let mut index = None;
        let place = match (named, log.dir.as_deref()) {
            (Some(path), _) => {
                index = Some(default.join(run_id));
                LogPlace::named(path)
            }
            (None, Some(dir)) if dir != default => {
                index = Some(default.join(run_id));
                LogPlace::in_folder(dir, run_id)
            }
            (None, _) => LogPlace::in_folder(&default, run_id),
        };
        let root = canonical_worktree(&loaded.root).map_err(|d| d.cause)?;
        Ok(place.history(&root, run_id, index))
    })())
}

/// Each target's slowest known cases, slowest first, with nextest priorities from 100 down.
pub fn priorities(
    home: &Home,
    project: &ProjectId,
    targets: &[String],
    keys: Option<&fast_gate_home::CaseKeys>,
) -> fast_gate_diag::Result<BTreeMap<String, Vec<(CaseId, i32)>>> {
    let mut out = BTreeMap::new();
    let Some(reader) = fast_gate_timings::open_reader(home)? else {
        return Ok(out);
    };
    for t in targets {
        let mut cases = fast_gate_timings::case_stats(&reader, project.as_str(), Some(t))?;
        cases.sort_by(|a, b| b.stats.p95_ms.total_cmp(&a.stats.p95_ms));
        let top: Vec<(CaseId, i32)> = cases
            .into_iter()
            .filter(|c| {
                !c.whole
                    && keys.is_some_and(|keys| {
                        c.case_key
                            .as_ref()
                            .is_some_and(|key| *key == keys.for_case(&c.case_id))
                    })
            })
            .take(SLOW_FIRST)
            .zip((1..=100).rev())
            .map(|(c, p)| (CaseId(c.case_id), p))
            .collect();
        if !top.is_empty() {
            out.insert(t.clone(), top);
        }
    }
    Ok(out)
}

pub fn pick(loaded: &Loaded, m: &ArgMatches) -> Result<Picked, Failure> {
    let names: Vec<String> = m
        .get_many::<String>("targets")
        .map(|v| v.cloned().collect())
        .unwrap_or_default();
    if !names.is_empty() {
        return named(loaded, &names);
    }
    choose(loaded, m.get_one::<String>("changed").map(String::as_str))
}

pub fn choose(loaded: &Loaded, changed: Option<&str>) -> Result<Picked, Failure> {
    let compiled = &loaded.compiled;
    if let Some(reference) = changed {
        let made = crate::commands::plan::changed(
            loaded,
            compiled,
            reference,
            fast_gate_select::Rung::Test,
        )?;
        return Ok(from_plan(loaded, &made.plan, made.header, made.base));
    }
    let plan = fast_gate_select::full(compiled)?;
    Ok(from_plan(
        loaded,
        &plan,
        "every default target".into(),
        None,
    ))
}

#[derive(Debug, PartialEq, Eq)]
pub enum EmptyPlan {
    IgnoredChanges,
    NothingChanged,
    NoTargets,
}

pub fn nothing_to_run(picked: &Picked) -> Option<EmptyPlan> {
    if !picked.targets.is_empty() {
        return None;
    }
    Some(match picked.selection {
        Some(fast_gate_select::Outcome::AllIgnored) => EmptyPlan::IgnoredChanges,
        Some(fast_gate_select::Outcome::NothingChanged) => EmptyPlan::NothingChanged,
        _ => EmptyPlan::NoTargets,
    })
}

pub fn early(picked: &Picked, empty: EmptyPlan, diags: &mut Vec<Diagnostic>) -> Report {
    use fast_gate_run::session::NoWork;
    let (no_work, why) = match empty {
        EmptyPlan::IgnoredChanges => (Some(NoWork::EveryChangeIgnored), None),
        EmptyPlan::NothingChanged => (
            None,
            Some("no path changed, so no target was selected".into()),
        ),
        EmptyPlan::NoTargets => (
            None,
            Some(format!(
                "no target was selected; {} left out, each named in left_out",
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
        use fast_gate_select::Outcome;
        let picked = |targets: Vec<String>, selection| Picked {
            targets,
            header: "h".into(),
            left_out: Vec::new(),
            selection,
            base: None,
            reasons: BTreeMap::new(),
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
