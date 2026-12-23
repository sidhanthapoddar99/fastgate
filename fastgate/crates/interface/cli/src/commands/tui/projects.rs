//! The projects of this machine for the live view: read and removed by the same code as
//! `fastgate projects` and `fastgate projects remove`.

use super::local::said;
use crate::commands::projects;
use fastgate_projects::Choice;
use fastgate_store::Located;
use fastgate_tui::projects::{Going, Project, Removal, Stays};

pub(super) fn read(located: &Located, measured: bool) -> Result<Vec<Project>, String> {
    let all = projects::listed(located, measured).map_err(said)?;
    let told = all.into_iter().map(|one| Project {
        bytes: one.bytes.as_ref().and_then(|bytes| bytes.total()),
        project: one.project,
        folder: one.folder,
        runs: one.runs,
        last_run_ms: one.last_run_ms,
        active: one.active,
        temporary: one.temporary,
        gone: one.folder_gone,
        half_removed: one.removal_began_ms.is_some(),
    });
    Ok(told.collect())
}

pub(super) fn preview(located: &Located, ids: &[String]) -> Result<Removal, String> {
    done(located, &Choice::Listed(ids.to_vec()), false)
}

pub(super) fn remove(located: &Located, shown: &[Going]) -> Result<Removal, String> {
    let shown = shown
        .iter()
        .map(|one| (one.project.clone(), one.last_run_ms));
    done(located, &Choice::Shown(shown.collect()), true)
}

fn done(located: &Located, choice: &Choice, apply: bool) -> Result<Removal, String> {
    let done = projects::remove_chosen(located, choice, apply).map_err(said)?;
    let go = done.remove.into_iter().map(|row| Going {
        bytes: row.project.bytes.as_ref().and_then(|bytes| bytes.total()),
        project: row.project.project,
        runs: row.project.runs,
        last_run_ms: row.project.last_run_ms,
        rows: row.rows,
        removed: row.removed,
    });
    let stay = done.stay.into_iter().map(|kept| Stays {
        project: kept.project,
        why: kept.why,
    });
    Ok(Removal {
        go: go.collect(),
        stay: stay.collect(),
        faults: done.faults.into_iter().map(|fault| fault.cause).collect(),
    })
}
