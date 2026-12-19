//! Inspect results, build lanes, CMake builds and run artifacts, and retain all but the last.

use super::{fault, old_builds, policy};
use crate::frame::spec::{Failure, Outcome};
use fastgate_cache::maintenance;
use fastgate_lang_cmake::folders;
use fastgate_lang_rust::builds::lane::{Info, Lanes, Pruned};
use fastgate_store::{Area, CacheShare, Home, ProjectId};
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
    for result in &projects {
        let _ = writeln!(
            text,
            "{} — {} bytes in results/, {} bytes of run artifacts",
            result.project, result.pass_bytes, result.run_bytes,
        );
        if result.trace_bytes > 0 {
            let _ = writeln!(text, "  {} bytes of cache traces", result.trace_bytes);
        }
        let lanes = home.map(|home| lanes(home, &result.project));
        let (lanes, left) =
            lanes.map_or_else(Default::default, |lanes| (lanes.list(), lanes.left_bytes()));
        for lane in &lanes {
            let _ = writeln!(text, "  {}", line(lane));
        }
        if left > 0 {
            let _ = writeln!(text, "  {left} bytes are left of removed build lanes");
        }
        let mut row = json!(result);
        row["lanes"] = json!(lanes);
        row["removed_lane_bytes"] = json!(left);
        let builds = home.map(|home| cmake(home, &result.project));
        let cmake = builds.as_deref().map(folders::list).unwrap_or_default();
        for folder in &cmake {
            let _ = writeln!(text, "  {}", cmake_line(folder));
        }
        let shared = builds.as_deref().and_then(folders::shared);
        if let Some(shared) = &shared {
            let _ = writeln!(text, "  {}", shared_line(shared));
        }
        row["cmake_builds"] = json!(cmake);
        row["cmake_shared_compiles"] = json!(shared);
        rows.push(row);
    }
    let of_projects = projects
        .iter()
        .filter_map(|it| Some(lanes(home?, &it.project)));
    let set = home.and_then(|home| fastgate_workspace::config::load_global(home.root()).ok());
    let retention = set.map(|it| it.global.retention).unwrap_or_default();
    let builds = old_builds::status(&mut text, of_projects, old_builds::by_hand(&retention));
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("projects", rows)
        .field("incremental_builds", builds))
}

fn lanes(home: &Home, project: &ProjectId) -> Lanes {
    Lanes::at(share(home, project, CacheShare::Lanes))
}

fn cmake(home: &Home, project: &ProjectId) -> PathBuf {
    share(home, project, CacheShare::Cmake)
}

fn share(home: &Home, project: &ProjectId, share: CacheShare) -> PathBuf {
    let cache = home.path(Area::Cache).join(project.folder_name());
    cache.join(share.name())
}

/// `build lane 1 — 2147483648 bytes, last used 3h ago, in use`.
fn line(lane: &Info) -> String {
    let last = last_use(lane.last_used_unix_ms, lane.busy == Some(true));
    let Info { lane, bytes, .. } = lane;
    format!("build lane {lane} — {bytes} bytes, {last}")
}

/// Prunes the notes of the Cargo build folders that were cleaned or are gone, and names them.
fn build_notes(home: &Home, project: &ProjectId, apply: bool, text: &mut String) -> Vec<PathBuf> {
    let share = share(home, project, CacheShare::Builds);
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
fn cmake_line(folder: &folders::Info) -> String {
    let last = last_use(folder.last_used_unix_ms, folder.busy);
    let folders::Info {
        checkout, bytes, ..
    } = folder;
    format!("CMake build of {checkout} — {bytes} bytes, {last}")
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
    let projects = home
        .map(|home| maintenance::prune(home, project, policy(&global), apply))
        .transpose()
        .map_err(|error| fault("prune", error))?
        .unwrap_or_default();
    let action = if apply { "Removed" } else { "Would remove" };
    let (mut text, mut rows) = (String::new(), serde_json::Map::new());
    let mut stayed = Vec::new();
    for (id, old) in &projects {
        let traces = match old.traces {
            0 => String::new(),
            count => format!(" and {count} cache traces"),
        };
        let _ = writeln!(
            text,
            "{id} — {action} {} results passes{traces} ({} bytes).",
            old.passes, old.bytes
        );
        let project = ProjectId::explicit(id)?;
        let pruned = home.map(|home| lanes(home, &project).prune(apply));
        let Pruned {
            lanes,
            busy,
            failed,
        } = pruned.unwrap_or_default();
        for lane in &lanes {
            let _ = writeln!(text, "  {action} {}", line(lane));
        }
        let cmake = home.map(|home| folders::prune(&cmake(home, &project), apply));
        let cmake = cmake.unwrap_or_default();
        for folder in &cmake.folders {
            let _ = writeln!(text, "  {action} {}", cmake_line(folder));
        }
        if let Some(shared) = &cmake.shared {
            let _ = writeln!(text, "  {action} {}", shared_line(shared));
        }
        let notes = home.map(|home| build_notes(home, &project, apply, &mut text));
        let faults = failed.into_iter().chain(cmake.failed).map(io::Error::other);
        stayed.extend(faults.map(|why| fault("prune", why)));
        let mut row = json!(old);
        row["lanes"] = json!(lanes);
        row["cmake_builds"] = json!(cmake.folders);
        row["cmake_shared_compiles"] = json!(cmake.shared);
        row["build_notes"] = json!(notes.unwrap_or_default());
        let busy = old.busy || busy || cmake.busy;
        row["busy"] = Value::Bool(busy);
        rows.insert(id.clone(), row);
        if busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    // The checkout around the current folder may be another project's than the one that was named.
    let mut builds = match project {
        None => old_builds::prune(
            &mut text,
            apply,
            old_builds::by_hand(&global.global.retention),
        ),
        Some(_) => Vec::new(),
    };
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

fn with_empty_status(mut text: String) -> String {
    if text.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    text
}
