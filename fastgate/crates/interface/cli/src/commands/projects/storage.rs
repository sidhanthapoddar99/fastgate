//! The same allocated sizes and daily preview as the Projects command, for Disk.
use super::{Home, Listed, Located, Preview, measured, total};
use fastgate_status::{Retention, Storage, StoredProject};
use fastgate_workspace::config::keys::global::RetentionSection;
use std::cmp::Reverse;
use std::path::Path;

pub(crate) fn read(path: &Path, settings: Option<RetentionSection>) -> Result<Storage, String> {
    let located = Located {
        path: path.into(),
        source: fastgate_store::Source::Default,
    };
    let home = Home::existing(&located).map_err(|e| e.cause)?;
    let all = home
        .as_ref()
        .map(fastgate_projects::read)
        .transpose()
        .map_err(|e| e.cause)?;
    let retention = settings.as_ref().map(|s| Retention {
        history_days: s.history_days,
        cache_days: s.cache_days,
        old_builds_after_days: s.old_builds_after_days,
        old_builds_keep: s.old_builds_keep,
    });
    let mut preview = home
        .as_ref()
        .zip(settings)
        .map(|(home, set)| Preview::with(home, set));
    let rows = measured(home.as_ref(), all.unwrap_or_default(), preview.as_mut());
    let total_bytes = total(rows.iter().map(|row| &row.project));
    let mut projects: Vec<_> = rows.into_iter().map(row).collect();
    projects.sort_by_key(|p| Reverse(p.bytes));
    Ok(Storage {
        total_bytes,
        projects,
        retention,
        last_cleanup_ms: preview.and_then(|p| p.last_cleanup_ms),
    })
}

fn row(
    Listed {
        project,
        next_cleanup,
    }: Listed,
) -> StoredProject {
    let bytes = project.bytes.unwrap_or_default();
    let id = &project.project;
    let command = if project.active.is_some() || bytes.total().is_none_or(|b| b == 0) {
        "fastgate projects".into()
    } else if !project.goes() && next_cleanup.is_some_and(|n| n.builds.is_some_and(|b| b > 0)) {
        format!("fastgate cache prune --project {id}")
    } else {
        format!("fastgate projects remove {id}")
    };
    StoredProject {
        project: project.project,
        runs: project.runs,
        bytes: bytes.total(),
        builds: bytes.builds,
        passes: bytes.passes,
        logs: bytes.logs,
        graph: bytes.graph,
        removed: bytes.removed,
        command,
        next_bytes: next_cleanup.and_then(|n| n.bytes()),
    }
}
