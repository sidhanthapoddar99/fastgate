//! The configured targets and their latest results in the current worktree.

use crate::frame::spec::{Failure, Outcome};
use clap::ArgMatches;
use fastgate_analytics::timings::WorktreeResult;
use fastgate_status::Part;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::git::Repo;
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

#[derive(Serialize)]
struct Worktree<'a> {
    root: &'a Path,
    project: &'a str,
    targets: BTreeMap<&'a str, Option<WorktreeResult>>,
    changes_by_commit: BTreeMap<String, Part<Changes>>,
}

#[derive(Serialize)]
struct Changes {
    base: String,
    paths: Vec<String>,
    outside_project: Vec<String>,
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let loaded = crate::selection::load(m)?;
    let root = crate::runview::canonical_worktree(&loaded.root)?;
    let (project, reader) = crate::runview::history(&loaded)?;
    let mut latest: BTreeMap<_, _> = match reader {
        Some(reader) => {
            fastgate_analytics::timings::worktree_results(&reader, project.as_str(), &root)?
                .into_iter()
                .collect()
        }
        None => BTreeMap::new(),
    };
    let targets = loaded
        .config
        .model
        .targets
        .keys()
        .map(|name| (name.as_str(), latest.remove(name)))
        .collect();
    let view = Worktree {
        root: &root,
        project: project.as_str(),
        changes_by_commit: changes(&loaded, &targets),
        targets,
    };
    Ok(Outcome::new()
        .text(text(&view))
        .field("worktree", &view)
        .diagnostics(loaded.warnings))
}

fn changes(
    loaded: &Loaded,
    targets: &BTreeMap<&str, Option<WorktreeResult>>,
) -> BTreeMap<String, Part<Changes>> {
    let mut out = BTreeMap::new();
    let repo = std::cell::OnceCell::new();
    for commit in targets.values().flatten().filter_map(|r| r.commit.as_ref()) {
        out.entry(commit.clone()).or_insert_with(|| {
            let repo = repo.get_or_init(|| {
                let repo = Repo::open(&loaded.root)?;
                crate::runview::take_indexes(loaded, &repo);
                fastgate_diag::Result::Ok(repo)
            });
            let changed = repo.as_ref().map_err(Clone::clone).and_then(|repo| {
                repo.changed_since(commit, |p| loaded.compiled.ignores_untracked(p))
            });
            match changed {
                Ok(diff) => match &diff.hidden {
                    // The list can miss an edit that an index flag hides, so it is no answer.
                    Some(hidden) => Part::Unknown {
                        why: hidden.describe(),
                    },
                    None => Part::Read(Changes {
                        base: diff.base,
                        paths: diff.paths,
                        outside_project: diff.outside,
                    }),
                },
                Err(d) => Part::Unknown { why: d.cause },
            }
        });
    }
    out
}

fn text(view: &Worktree<'_>) -> String {
    let mut out = format!("{} ({})\n", view.root.display(), view.project);
    for (target, result) in &view.targets {
        let Some(run) = result else {
            let _ = writeln!(out, "  {target}  no recorded run");
            continue;
        };
        let _ = write!(
            out,
            "  {target}  {} · run {} · started {}",
            run.status.replace('_', " "),
            run.run_id,
            age(run.started_ms)
        );
        if let Some(filter) = &run.filter {
            let _ = write!(out, " · filter {filter:?}");
        }
        if !run.complete {
            out.push_str(" · incomplete");
        }
        let _ = writeln!(out, " · {}", change_text(run, view));
    }
    out
}

pub(in crate::commands) fn age(started_ms: i64) -> String {
    let seconds = fastgate_base::time::now_ms()
        .checked_sub(u64::try_from(started_ms).unwrap_or(0))
        .map(|ms| ms / 1000);
    match seconds {
        Some(seconds @ 0..=59) => format!("{seconds}s ago"),
        Some(seconds @ 60..=3599) => format!("{}m ago", seconds / 60),
        Some(seconds @ 3600..=86399) => format!("{}h ago", seconds / 3600),
        Some(seconds) => format!("{} days ago", seconds / 86400),
        None => "after the current clock time".into(),
    }
}

fn change_text(run: &WorktreeResult, view: &Worktree<'_>) -> String {
    match run
        .commit
        .as_ref()
        .and_then(|id| view.changes_by_commit.get(id))
    {
        Some(Part::Read(diff)) => summarize_changes(diff),
        Some(Part::Unknown { why } | Part::None { why }) => format!("changes unknown ({why})"),
        None => "changes unknown (no recorded commit)".into(),
    }
}

fn summarize_changes(diff: &Changes) -> String {
    const SHOWN: usize = 3;
    let count = diff.paths.len() + diff.outside_project.len();
    let mut summary = format!("{count} changed path(s) against {}", diff.base);
    for path in diff.paths.iter().chain(&diff.outside_project).take(SHOWN) {
        let _ = write!(summary, " · {path:?}");
    }
    if count > SHOWN {
        let _ = write!(summary, " · {} more", count - SHOWN);
    }
    summary
}
