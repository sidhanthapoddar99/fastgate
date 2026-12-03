//! Resolve the existing disable selector before rotating a target's tree key.

use super::fault;
use crate::frame::spec::{Failure, Outcome};
use fastgate_cache::maintenance::{self, Disable, Enable};
use fastgate_diag::{Diagnostic, codes};
use fastgate_home::{Home, ProjectId};
use std::io;

pub(super) fn run(
    home: Option<&Home>,
    project: &ProjectId,
    name: &str,
) -> Result<Outcome, Failure> {
    let mut reset = None;
    let result = match home {
        Some(home) => maintenance::enable_with(home, project, name, |resolved| {
            reset = reset_tree(home, project, name, resolved)?;
            Ok(())
        })
        .map_err(|error| fault("enable", error))?,
        None => Enable::Absent,
    };
    Ok(render(project, name, result, reset.as_deref()))
}

fn reset_tree(
    home: &Home,
    project: &ProjectId,
    request: &str,
    disabled: Option<&Disable>,
) -> io::Result<Option<String>> {
    let Some(target) = target(request, disabled) else {
        return Ok(None);
    };
    let target = target.strip_prefix("native:").unwrap_or(target);
    let Some(store) =
        fastgate_reuse::open_existing_store(home, project).map_err(io::Error::other)?
    else {
        return Ok(None);
    };
    store.reset_target(target).map_err(io::Error::other)?;
    Ok(Some(target.to_owned()))
}

fn target<'a>(request: &'a str, disabled: Option<&'a Disable>) -> Option<&'a str> {
    if let Some(disabled) = disabled {
        if disabled.kind != "target" {
            return None;
        }
        if let Some(name) = &disabled.name {
            return Some(name);
        }
    }
    match request.split_once(':') {
        Some(("target", name)) if !name.is_empty() => Some(name),
        None if !request.is_empty() => Some(request),
        _ => None,
    }
}

fn render(project: &ProjectId, request: &str, result: Enable, reset: Option<&str>) -> Outcome {
    let outcome = Outcome::new()
        .field("project", project)
        .field("tree_reset", reset);
    let reset_line = reset.map(|name| format!("{project}: reset tree keys for {name}"));
    if let (Enable::Absent, Some(line)) = (&result, &reset_line) {
        return outcome
            .field("enable", serde_json::json!({"state": "reset"}))
            .text(line);
    }
    let outcome = outcome.field("enable", &result);
    match result {
        Enable::Cleared { disabled } => {
            let mut text = format!(
                "{project}: cleared {} (disabled at Unix time {} ms: {})",
                disabled.selector, disabled.disabled_at_unix_ms, disabled.reason
            );
            if let Some(line) = reset_line {
                text.push('\n');
                text.push_str(&line);
            }
            outcome.text(text)
        }
        Enable::Absent => outcome.text(format!("{project}: no disable marker for {request}")),
        Enable::Ambiguous => outcome.diagnostics([Diagnostic::error(
            &codes::cli::USAGE,
            format!("{project}: {request} matches a target and a tool. Use target:{request} or tool:{request}."),
        )]),
    }
}
