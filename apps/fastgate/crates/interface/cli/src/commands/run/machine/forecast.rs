//! The queue forecasts the whole run from complete results for the same selection.

use super::{Failure, Queue, Request, RunKind, Work};
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_queue::{Finished, TOOL_WIDTH_ENV_NAMES};
use fastgate_run::contract::Filter;
use sha2::{Digest, Sha256};

pub(super) fn load(
    queue: &Queue,
    work: &Work<'_>,
    request: &mut Request,
) -> Result<Option<WorkloadHistory>, Failure> {
    let Some(workload) = workload(work) else {
        return Ok(None);
    };
    let key = format!("{}:{workload}", request.target);
    let history = queue
        .store
        .workload_history(&request.project, &key, request.class)?;
    if let Some(estimate) = history.estimate() {
        estimate.apply(request, 0);
    }
    Ok(Some(history))
}

pub(super) fn record(history: Option<WorkloadHistory>, finished: &Finished, exit: u8) {
    if exit == 0
        && let Some(history) = history
        && let Some(sample) =
            MeasuredRun::exited_at_kernel_peak(finished).or_else(|| MeasuredRun::exited(finished))
    {
        let _ = history.record_pass(sample);
    }
}

fn workload(work: &Work<'_>) -> Option<String> {
    if work.write_cap.is_some() {
        return None;
    }
    if let [name] = work.picked.targets.as_slice() {
        return match &work.loaded.config.runs[name].kind {
            RunKind::Command { .. } if work.filter.is_some() => None,
            RunKind::Command {
                threads: Some(width),
                junit,
                ..
            } => {
                let run = &work.loaded.config.runs[name];
                let overrides = TOOL_WIDTH_ENV_NAMES.map(|key| run.env.get(key));
                digest(work, &("command-width-v1", name, width, junit, overrides))
            }
            RunKind::Command { junit: false, .. } => digest(work, &[name]),
            RunKind::Rust(_) | RunKind::Go(_) => match work.filter {
                Some(Filter::Case(case)) => digest(work, &[&case.0]),
                None => digest(work, &[name]),
                _ => None,
            },
            _ => selection(work),
        };
    }
    selection(work)
}

fn selection(work: &Work<'_>) -> Option<String> {
    if work.filter.is_some() {
        return None;
    }
    digest(
        work,
        &("run-v1", &work.picked.targets, &work.picked.rust_scopes),
    )
}

fn digest(work: &Work<'_>, value: &impl serde::Serialize) -> Option<String> {
    let value = serde_json::to_value(value).ok()?;
    let redactor = fastgate_run::session::run_redactor(&work.loaded.config, work.filter);
    if contains_secret(&value, &|text| redactor.apply(text) != text) {
        return None;
    }
    serde_json::to_vec(&value).ok().map(|bytes| {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

fn contains_secret(value: &serde_json::Value, hidden: &impl Fn(&str) -> bool) -> bool {
    match value {
        serde_json::Value::String(text) => hidden(text),
        serde_json::Value::Array(items) => items.iter().any(|item| contains_secret(item, hidden)),
        serde_json::Value::Object(fields) => fields
            .iter()
            .any(|(name, item)| hidden(name) || contains_secret(item, hidden)),
        _ => false,
    }
}
