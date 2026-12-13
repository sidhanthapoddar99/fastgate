//! Inspect results, build lanes and run artifacts, and retain results and lanes.

use super::{fault, policy};
use crate::frame::spec::{Failure, Outcome};
use fastgate_cache::maintenance;
use fastgate_lang_rust::builds::lane::{Info, Lanes, Pruned};
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use serde_json::{Value, json};
use std::{fmt::Write, io, path::Path};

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
        rows.push(row);
    }
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("projects", rows))
}

fn lanes(home: &Home, project: &ProjectId) -> Lanes {
    let cache = home.path(Area::Cache).join(project.folder_name());
    Lanes::at(cache.join(CacheShare::Lanes.name()))
}

/// `build lane 1 — 2147483648 bytes, last used 3h ago, in use`.
fn line(lane: &Info) -> String {
    let now = fastgate_base::time::now_ms();
    let used = lane.last_used_unix_ms.map_or("never used".into(), |used| {
        let ago = fastgate_base::format::duration(now.saturating_sub(used));
        format!("last used {ago} ago")
    });
    let busy = if lane.busy == Some(true) {
        ", in use"
    } else {
        ""
    };
    let Info { lane, bytes, .. } = lane;
    format!("build lane {lane} — {bytes} bytes, {used}{busy}")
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
        let _ = writeln!(
            text,
            "{id} — {action} {} results passes ({} bytes).",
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
        let faults = failed.into_iter().map(io::Error::other);
        stayed.extend(faults.map(|why| fault("prune", why)));
        let mut row = json!(old);
        row["lanes"] = json!(lanes);
        row["busy"] = Value::Bool(old.busy || busy);
        rows.insert(id.clone(), row);
        if old.busy || busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("applied", apply)
        .field("projects", rows)
        .diagnostics(global.warnings)
        .diagnostics(stayed))
}

fn with_empty_status(mut text: String) -> String {
    if text.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    text
}
