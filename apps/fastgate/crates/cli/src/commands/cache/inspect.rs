//! Join the independently owned results and tree stores for status and retention.

use super::{fault, policy};
use crate::frame::spec::{Failure, Outcome};
use fastgate_cache::maintenance::{self, Pruned, Status};
use fastgate_home::{Home, ProjectId};
use fastgate_passes::{Maintained, Maintenance, PROJECT_CAP_BYTES, Store};
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write, path::Path, time::SystemTime};

#[derive(Serialize)]
struct ProjectStatus {
    #[serde(flatten)]
    results: Status,
    tree_bytes: u64,
    total_pass_bytes: u64,
    max_pass_bytes: u64,
}

pub(super) fn status(home: Option<&Home>, project: Option<&ProjectId>) -> Result<Outcome, Failure> {
    let projects = home
        .map(|home| statuses(home, project))
        .transpose()?
        .unwrap_or_default();
    let mut text = String::new();
    for status in &projects {
        let result = &status.results;
        let _ = writeln!(
            text,
            "{} — {} bytes in results/, {} bytes in tree/ ({} of {} shared pass bytes), {} bytes of trace history, {} bytes of run artifacts",
            result.project,
            result.pass_bytes,
            status.tree_bytes,
            status.total_pass_bytes,
            status.max_pass_bytes,
            result.trace_bytes,
            result.run_bytes,
        );
        for entry in &result.disabled {
            let _ = writeln!(
                text,
                "  {} disabled at Unix time {} ms — {}",
                entry.selector, entry.disabled_at_unix_ms, entry.reason
            );
        }
    }
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("projects", projects))
}

fn statuses(home: &Home, project: Option<&ProjectId>) -> Result<Vec<ProjectStatus>, Failure> {
    maintenance::status(home, project)
        .map_err(|error| fault("status", error))?
        .into_iter()
        .map(|results| {
            let tree_bytes = Store::existing_bytes(home, &results.project)?;
            Ok(ProjectStatus {
                total_pass_bytes: results.pass_bytes.saturating_add(tree_bytes),
                results,
                tree_bytes,
                max_pass_bytes: PROJECT_CAP_BYTES,
            })
        })
        .collect()
}

#[derive(Serialize)]
struct ProjectPruned {
    #[serde(flatten)]
    results: Pruned,
    tree_segments_removed: u64,
    tree_segments_written: u64,
    tree_seals_removed: u64,
    tree_bytes_reclaimed: u64,
    tree_excess_bytes: Option<u64>,
}

impl ProjectPruned {
    fn of(mut results: Pruned, tree: Maintained) -> Self {
        results.busy |= tree.busy;
        Self {
            results,
            tree_segments_removed: tree.segments_removed,
            tree_segments_written: tree.segments_written,
            tree_seals_removed: tree.seals_removed,
            tree_bytes_reclaimed: tree.bytes_reclaimed,
            tree_excess_bytes: tree.excess_bytes,
        }
    }
}

pub(super) fn prune(
    home: Option<&Home>,
    path: &Path,
    project: Option<&ProjectId>,
    apply: bool,
) -> Result<Outcome, Failure> {
    let global = fastgate_config::load_global(home.map_or(path, Home::root)).map_err(Failure)?;
    let now = SystemTime::now();
    let mode = if apply {
        Maintenance::Apply
    } else {
        Maintenance::Preview
    };
    let projects = home
        .map(|home| project_prunes(home, project, policy(&global), apply, mode, now))
        .transpose()?
        .unwrap_or_default();
    let text = prune_text(&projects, apply);
    Ok(Outcome::new()
        .text(text)
        .field("applied", apply)
        .field("projects", projects)
        .diagnostics(global.warnings))
}

fn prune_text(projects: &BTreeMap<String, ProjectPruned>, apply: bool) -> String {
    let action = if apply { "Removed" } else { "Would remove" };
    let mut text = String::new();
    for (id, pruned) in projects {
        let old = &pruned.results;
        let _ = writeln!(
            text,
            "{id} — {action} {} results passes, {} trace entries and {} run folders ({} bytes).",
            old.passes, old.traces, old.runs, old.bytes
        );
        let _ = writeln!(
            text,
            "  {action} {} tree segments and {} seals with {} replacement segments ({} bytes reclaimed).",
            pruned.tree_segments_removed,
            pruned.tree_seals_removed,
            pruned.tree_segments_written,
            pruned.tree_bytes_reclaimed
        );
        if let Some(excess) = pruned.tree_excess_bytes.filter(|bytes| *bytes > 0) {
            let remains = if apply { "remains" } else { "would remain" };
            let _ = writeln!(
                text,
                "  This project {remains} {excess} bytes over the shared pass cap."
            );
        }
        if old.busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    with_empty_status(text)
}

fn project_prunes(
    home: &Home,
    project: Option<&ProjectId>,
    policy: maintenance::Policy,
    apply: bool,
    mode: Maintenance,
    now: SystemTime,
) -> Result<BTreeMap<String, ProjectPruned>, Failure> {
    maintenance::prune(home, project, policy, apply, now)
        .map_err(|error| fault("prune", error))?
        .into_iter()
        .map(|(id, results)| {
            let project = ProjectId::explicit(&id)?;
            let tree = prune_tree(home, &project, results.remaining_pass_bytes, mode, now)?;
            Ok((id, ProjectPruned::of(results, tree)))
        })
        .collect()
}

pub(super) fn prune_tree(
    home: &Home,
    project: &ProjectId,
    results_bytes: u64,
    mode: Maintenance,
    now: SystemTime,
) -> fastgate_diag::Result<Maintained> {
    match fastgate_reuse::open_existing_store(home, project)? {
        Some(store) => store.maintain(results_bytes, mode, now),
        None => Ok(Maintained {
            excess_bytes: Some(results_bytes.saturating_sub(PROJECT_CAP_BYTES)),
            ..Maintained::default()
        }),
    }
}

fn with_empty_status(mut text: String) -> String {
    if text.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    text
}
