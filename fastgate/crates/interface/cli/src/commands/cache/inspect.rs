//! Inspect results, build lanes, CMake builds and run artifacts, and retain all but the last.

use super::by_days;
use super::daily::{self, Turn};
use super::old_builds::{self, Also, Builds, Gone};
use super::{fault, policy};
use crate::frame::spec::{Failure, Outcome};
use fastgate_base::fs::upkeep::{self, How, Look};
use fastgate_base::time::now_ms;
use fastgate_cache::maintenance;
use fastgate_lang_cmake::folders;
use fastgate_lang_rust::builds::lane::Info;
use fastgate_lint::run::folders as lint;
use fastgate_queue::disk;
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use fastgate_workspace::config::global::Reserve;
use serde_json::{Value, json};
use std::{
    fmt::Write,
    io,
    path::{Path, PathBuf},
};

pub(super) fn status(home: Option<&Home>, project: Option<&ProjectId>) -> Result<Outcome, Failure> {
    let projects = home
        .map(|home| maintenance::status(home, project))
        .transpose()
        .map_err(|error| fault("status", error))?
        .unwrap_or_default();
    let (mut text, mut rows) = (String::new(), Vec::new());
    let of_projects = projects
        .iter()
        .filter_map(|it| Some(builds(home?, &it.project)));
    let builds: Vec<Builds> = of_projects.collect();
    for (result, builds) in projects.iter().zip(&builds) {
        let _ = writeln!(
            text,
            "{} — {} bytes in results/, {} bytes of run artifacts",
            result.project, result.pass_bytes, result.run_bytes,
        );
        if result.trace_bytes > 0 {
            let _ = writeln!(text, "  {} bytes of cache traces", result.trace_bytes);
        }
        let (lanes, left) = (builds.lanes.list(), builds.lanes.left_bytes());
        for lane in &lanes {
            let _ = writeln!(text, "  {}", line(lane));
        }
        if left > 0 {
            let _ = writeln!(text, "  {left} bytes are left of removed build lanes");
        }
        let mut row = json!(result);
        row["lanes"] = json!(lanes);
        row["removed_lane_bytes"] = json!(left);
        let (cmake, lint) = (folders::list(&builds.cmake), lint::list(&builds.lint));
        for (what, all) in [("CMake", &cmake), ("lint", &lint)] {
            for folder in all {
                let _ = writeln!(text, "  {}", folder_line(what, folder));
            }
        }
        let shared = folders::shared(&builds.cmake);
        if let Some(shared) = &shared {
            let _ = writeln!(text, "  {}", shared_line(shared));
        }
        row["cmake_builds"] = json!(cmake);
        row["cmake_shared_compiles"] = json!(shared);
        row["lint_builds"] = json!(lint);
        rows.push(row);
    }
    let set = home.and_then(|home| fastgate_workspace::config::load_global(home.root()).ok());
    let retention = set.map(|it| it.global.retention).unwrap_or_default();
    let builds = old_builds::status(&mut text, &builds, old_builds::by_hand(&retention));
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("projects", rows)
        .field("incremental_builds", builds))
}

fn cache(home: &Home, project: &ProjectId) -> PathBuf {
    home.path(Area::Cache).join(project.folder_name())
}

fn builds(home: &Home, project: &ProjectId) -> Builds {
    Builds::at(&cache(home, project))
}

/// `build lane 1 — 2147483648 bytes, last used 3h ago, in use`.
fn line(lane: &Info) -> String {
    let last = last_use(lane.last_used_unix_ms, lane.busy == Some(true));
    let Info { lane, bytes, .. } = lane;
    format!("build lane {lane} — {bytes} bytes, {last}")
}

/// Prunes the notes of the Cargo build folders that were cleaned or are gone, and names them.
fn build_notes(home: &Home, project: &ProjectId, apply: bool, text: &mut String) -> Vec<PathBuf> {
    let share = cache(home, project).join(CacheShare::Builds.name());
    let stale = fastgate_lang_rust::builds::notes::prune(&share, apply);
    let action = if apply { "Removed" } else { "Would remove" };
    for folder in &stale {
        let _ = writeln!(
            text,
            "  {action} notes of a cleaned build: {}",
            folder.display()
        );
    }
    stale
}

/// `CMake build of /home/me/project — 2147483648 bytes, last used 3h ago`.
fn folder_line(what: &str, folder: &upkeep::Info) -> String {
    let last = last_use(folder.last_used_unix_ms, folder.busy);
    let (bytes, of) = (
        folder.bytes,
        match &*folder.checkout {
            "" => ", checkout not known".to_owned(),
            checkout => format!(" of {checkout}"),
        },
    );
    format!("{what} build{of} — {bytes} bytes, {last}")
}

/// `shared C and C++ compiles — 2147483648 bytes, last used 3h ago`.
fn shared_line(shared: &folders::Shared) -> String {
    let last = last_use(shared.last_used_unix_ms, false);
    let bytes = shared.bytes;
    format!("shared C and C++ compiles — {bytes} bytes, {last}")
}

fn last_use(at: Option<u64>, busy: bool) -> String {
    let now = fastgate_base::time::now_ms();
    let used = at.map_or("never used".into(), |used| {
        let ago = fastgate_base::format::duration(now.saturating_sub(used));
        format!("last used {ago} ago")
    });
    format!("{used}{}", if busy { ", in use" } else { "" })
}

pub(super) fn prune(
    home: Option<&Home>,
    path: &Path,
    project: Option<&ProjectId>,
    apply: bool,
) -> Result<Outcome, Failure> {
    let global =
        fastgate_workspace::config::load_global(home.map_or(path, Home::root)).map_err(Failure)?;
    let (action, how) = match apply {
        true => ("Removed", How::Whole),
        false => ("Would remove", How::Preview),
    };
    let (mut text, mut rows) = (String::new(), serde_json::Map::new());
    let builds_only = fastgate_lang_rust::builds::old::CLEANS && !maintenance::PRUNES_RESULTS;
    let projects = if builds_only {
        text.push_str(
            "On macOS, fastgate can clean builds but cannot prune saved results or traces yet.\n",
        );
        let ids = home
            .map(|home| home.projects_in(Area::Cache))
            .transpose()?
            .unwrap_or_default();
        ids.into_iter()
            .filter(|id| project.is_none_or(|asked| asked == id))
            .map(|id| (id.as_str().to_owned(), maintenance::Pruned::default()))
            .collect()
    } else {
        home.map(|home| maintenance::prune(home, project, policy(&global.global.retention), apply))
            .transpose()
            .map_err(|error| fault("prune", error))?
            .unwrap_or_default()
    };
    let mut stayed = Vec::new();
    let all = home.map_or_else(PathBuf::new, |home| home.path(Area::Cache));
    let mut turn = home
        .filter(|_| apply)
        .and_then(|home| Turn::take(home, true));
    let notes = match &mut turn {
        Some(turn) => turn.notes(),
        None => home.map(daily::notes).unwrap_or_default(),
    };
    let mut look = Look::new(
        &all,
        how,
        notes,
        (now_ms(), by_days::kept(&global.global.retention)),
    );
    let also = by_hand(home, &global.global.reserve)?;
    for (id, old) in &projects {
        let traces = match old.traces {
            0 => String::new(),
            count => format!(" and {count} cache traces"),
        };
        if !builds_only {
            let _ = writeln!(
                text,
                "{id} — {action} {} results passes{traces} ({} bytes).",
                old.passes, old.bytes
            );
        }
        let project = ProjectId::explicit(id)?;
        let builds = home
            .map(|home| builds(home, &project))
            .expect("a project's home");
        let Gone {
            lanes,
            cmake,
            shared,
            lint,
        } = builds.clean(also, &mut look);
        let own = |folder| {
            Some(Info {
                busy: None,
                ..Info::of(folder)?
            })
        };
        let numbers: Vec<Info> = lanes.folders.iter().filter_map(own).collect();
        for lane in &numbers {
            let _ = writeln!(text, "  {action} {}", line(lane));
        }
        for (what, pruned) in [("CMake", &cmake), ("lint", &lint)] {
            for folder in &pruned.folders {
                let _ = writeln!(text, "  {action} {}", folder_line(what, folder));
            }
        }
        if let Some(shared) = &shared {
            let _ = writeln!(text, "  {action} {}", shared_line(shared));
        }
        let notes = home.map(|home| build_notes(home, &project, apply, &mut text));
        let busy = old.busy || lanes.busy || cmake.busy || lint.busy;
        let faults = [lanes.failed, cmake.failed, lint.failed].concat();
        let faults = faults.into_iter().map(io::Error::other);
        stayed.extend(faults.map(|why| fault("prune", why)));
        let mut row = json!(old);
        row["lanes"] = json!(numbers);
        row["cmake_builds"] = json!(cmake.folders);
        row["cmake_shared_compiles"] = json!(shared);
        row["lint_builds"] = json!(lint.folders);
        row["build_notes"] = json!(notes.unwrap_or_default());
        row["busy"] = Value::Bool(busy);
        rows.insert(id.clone(), row);
        if busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    if let Some(turn) = &mut turn {
        turn.keep(look);
    }
    // The checkout around the current folder may be another project's than the one that was named.
    let mut builds = match project {
        None => old_builds::prune(&mut text, apply, &global.global.retention),
        Some(_) => Vec::new(),
    };
    drop(turn);
    let faults = builds
        .iter_mut()
        .flat_map(|it| std::mem::take(&mut it.failed));
    stayed.extend(faults.map(|why| fault("prune", io::Error::other(why))));
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("applied", apply)
        .field("projects", rows)
        .field("incremental_builds", builds)
        .diagnostics(global.warnings)
        .diagnostics(stayed))
}

/// What a prune takes that a person asks for.
fn by_hand(home: Option<&Home>, reserve: &Reserve) -> fastgate_diag::Result<Also> {
    let floor = reserve.limits()?.disk_floor;
    let takes = |home: &Home| disk::takes(&home.path(Area::Cache), floor, 0);
    Ok(match home.and_then(takes) {
        Some(false) => Also::LanesAndOlder,
        _ => Also::Lanes,
    })
}

fn with_empty_status(mut text: String) -> String {
    if text.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    text
}
