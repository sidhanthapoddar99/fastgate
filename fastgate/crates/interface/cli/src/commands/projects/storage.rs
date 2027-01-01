//! The same allocated sizes and daily preview as the Projects command, for Disk.
use super::{Home, Listed, Located, Preview, measured, total};
use crate::commands::cache::old_builds::Also;
use fastgate_status::{Retention, SpaceLevel, Storage, StoredProject};
use fastgate_workspace::config::keys::global::RetentionSection;
use std::cmp::Reverse;
use std::path::Path;

pub(crate) fn read(
    path: &Path,
    settings: Option<RetentionSection>,
    level: Option<SpaceLevel>,
) -> Result<Storage, String> {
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
    let mut preview = home.as_ref().zip(settings).map(|(home, set)| {
        let by_hand = match level {
            Some(SpaceLevel::Critical) => Some(Also::LanesAndOlder),
            Some(SpaceLevel::Watch) => Some(Also::Lanes),
            _ => None,
        };
        Preview::with(home, set, by_hand)
    });
    let rows = measured(home.as_ref(), all.unwrap_or_default(), preview.as_mut());
    let total_bytes = total(rows.iter().map(|row| &row.project));
    let mut projects: Vec<_> = rows
        .into_iter()
        .map(|r| row(r, level, preview.as_mut(), retention.as_ref()))
        .collect();
    projects.sort_by_key(|p| Reverse(p.bytes));
    Ok(Storage {
        level,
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
    level: Option<SpaceLevel>,
    preview: Option<&mut Preview<'_>>,
    retention: Option<&Retention>,
) -> StoredProject {
    let bytes = project.bytes.unwrap_or_default();
    let command = advice(&project, level, preview, retention);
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

fn advice(
    project: &fastgate_projects::Project,
    level: Option<SpaceLevel>,
    preview: Option<&mut Preview<'_>>,
    retention: Option<&Retention>,
) -> Option<String> {
    let id = &project.project;
    let idle =
        project.active.is_none() && project.bytes.and_then(|b| b.total()).is_some_and(|b| b > 0);
    let gone = idle && project.folder_gone;
    if level == Some(SpaceLevel::Fine) && !gone {
        return None;
    }
    let pressure = matches!(level, Some(SpaceLevel::Watch | SpaceLevel::Critical));
    if pressure && idle && preview.is_some_and(|p| p.can_prune(id)) {
        return Some(format!("fastgate cache prune --project {id}"));
    }
    let old = project
        .last_use_ms
        .zip(retention)
        .is_some_and(|(last, set)| {
            let now = fastgate_base::time::now_ms();
            let keep = fastgate_base::fs::upkeep::DAY_MS * u64::from(set.cache_days);
            u64::try_from(last).is_ok_and(|at| now.saturating_sub(at) > keep)
        });
    if level.is_some() && (gone || (pressure && idle && old)) {
        return Some(format!("fastgate projects remove {id}"));
    }
    Some("fastgate projects".into())
}
