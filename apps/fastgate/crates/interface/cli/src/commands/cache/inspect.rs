//! Inspect and retain results and run artifacts.

use super::{fault, policy};
use crate::frame::spec::{Failure, Outcome};
use fastgate_cache::maintenance;
use fastgate_store::{Home, ProjectId};
use std::{fmt::Write, path::Path, time::SystemTime};

pub(super) fn status(home: Option<&Home>, project: Option<&ProjectId>) -> Result<Outcome, Failure> {
    let projects = home
        .map(|home| maintenance::status(home, project))
        .transpose()
        .map_err(|error| fault("status", error))?
        .unwrap_or_default();
    let mut text = String::new();
    for result in &projects {
        let _ = writeln!(
            text,
            "{} — {} bytes in results/, {} bytes of run artifacts",
            result.project, result.pass_bytes, result.run_bytes,
        );
    }
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("projects", projects))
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
        .map(|home| {
            maintenance::prune(
                home,
                project,
                policy(&global),
                apply,
                SystemTime::now(),
                crate::commands::queue::project_idle,
            )
        })
        .transpose()
        .map_err(|error| fault("prune", error))?
        .unwrap_or_default();
    let action = if apply { "Removed" } else { "Would remove" };
    let mut text = String::new();
    for (id, old) in &projects {
        let _ = writeln!(
            text,
            "{id} — {action} {} results passes and {} run folders ({} bytes).",
            old.passes, old.runs, old.bytes
        );
        if old.busy {
            text.push_str("  Kept artifacts in use or with unverified retirement.\n");
        }
    }
    Ok(Outcome::new()
        .text(with_empty_status(text))
        .field("applied", apply)
        .field("projects", projects)
        .diagnostics(global.warnings))
}

fn with_empty_status(mut text: String) -> String {
    if text.is_empty() {
        text.push_str("No project cache or run artifacts found.\n");
    }
    text
}
