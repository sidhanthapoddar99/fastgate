//! The queue forecasts the whole run from complete results for the same selection.

use super::{Failure, Queue, Request, RunKind, Work};
use fastgate_base::env::TOOL_WIDTH_ENV_NAMES;
use fastgate_base::format::bytes;
use fastgate_queue::Finished;
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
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
    Ok(Some(queue.size_from_history(request, &key)?))
}

/// The history of a gate's tests, for a gate that may borrow threads. It sizes no memory: a gate
/// gets what it got before anything was measured.
pub(in crate::commands::run) fn gate(
    queue: &Queue,
    work: &Work<'_>,
    request: &mut Request,
) -> Result<Option<WorkloadHistory>, Failure> {
    if !queue.limits.lends || work.picked.targets.is_empty() {
        return Ok(None);
    }
    let Some(workload) = workload(work) else {
        return Ok(None);
    };
    let key = format!("{}:{workload}", request.target);
    Ok(Some(queue.borrow_from_history(request, &key)?))
}

/// A run whose report judged every selected case, so its peak is the peak of the whole work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Judged {
    exit: u8,
    /// No target reused an earlier pass, so this run did all of the work itself.
    fresh: bool,
    /// Go's own cache answered cases, which used no memory.
    cached: bool,
}

impl Judged {
    /// `None` for a run that says less: one that was stopped, could not run, or failed to build.
    /// A run with failed tests counts only when the report shows a result for every case.
    pub(super) fn read(doc: &serde_json::Value, exit: u8) -> Option<Self> {
        let targets = doc["targets"].as_array()?;
        let whole = match exit {
            0 => true,
            1 => nothing_left(&doc["stopped"]) && targets.iter().all(every_case_ran),
            _ => false,
        };
        let fresh = targets.iter().all(ran_whole);
        let cached = targets.iter().any(cached_by_go);
        whole.then_some(Self {
            exit,
            fresh,
            cached,
        })
    }
}

/// Whether the target reused no pass, and none of its parts did. Its own row names a pass only when
/// every part reused one.
fn ran_whole(target: &serde_json::Value) -> bool {
    let reused = |row: &serde_json::Value| row["reused"]["origin"].is_string();
    let mut parts = target["parts"].as_array().into_iter().flatten();
    !reused(target) && !parts.any(reused)
}

fn cached_by_go(target: &serde_json::Value) -> bool {
    target["cached_by_go"]["cases"].as_u64() > Some(0)
}

/// Whether the target did all of its work, so the memory of the run is that of the whole target.
pub(in crate::commands) fn used_all(target: &serde_json::Value) -> bool {
    ran_whole(target) && !cached_by_go(target)
}

/// Whether a run that stopped at its first failure had no case, part or target left by then.
fn nothing_left(stopped: &serde_json::Value) -> bool {
    let none = |key: &str| stopped[key].as_array().is_some_and(Vec::is_empty);
    stopped.is_null()
        || (none("not_run")
            && none("untouched_targets")
            && (stopped["untouched_parts"].is_null() || none("untouched_parts")))
}

fn every_case_ran(target: &serde_json::Value) -> bool {
    let cases = |key: &str| target["cases"][key].as_u64();
    match target["status"].as_str() {
        Some("passed") => true,
        // A build that failed has no failed case.
        Some("failed") => cases("failed") > Some(0) && cases("not_run") == Some(0),
        _ => false,
    }
}

/// Teaches the workload's next run what this one used.
pub(super) fn record(
    history: Option<WorkloadHistory>,
    finished: &Finished,
    judged: Option<Judged>,
    lease: &fastgate_queue::Lease,
) {
    if let (Some(history), Some(judged)) = (history, judged)
        && let Some(sample) = MeasuredRun::judged(finished, judged.exit.into())
    {
        let _ = if judged.fresh {
            history.record_whole(sample, lease.held_threads().filter(|_| !judged.cached))
        } else {
            history.record_pass(sample)
        };
    }
}

/// After a run was stopped at its own cap: records the stop, and says what the next run asks for.
/// `None` when the run was not stopped there, or nothing would make the next run ask for more.
pub(super) fn after_stop(
    queue: &Queue,
    asked: &Request,
    history: Option<&WorkloadHistory>,
    finished: &Finished,
    lease: &fastgate_queue::Lease,
) -> Option<String> {
    if !finished.stopped_at_cap() || queue.child_memory_budget().is_some() {
        return None;
    }
    let most = queue.most_memory(asked).ok()?;
    let cap = lease.runner_memory();
    let recorded = history.and_then(|history| history.record_runner_stop(lease).ok());
    // A run starts with a little less than the most when other programs hold the rest.
    if cap >= most - most / 8 {
        return Some(format!(
            "the run already had {}, about the most its limits allow. Run it on fewer threads \
             (`threads` on the target, or `[share] cpu`), or allow it more with a larger \
             `[share] memory`",
            bytes(cap)
        ));
    }
    recorded.map(|()| {
        let next = cap.saturating_mul(2).min(most);
        format!(
            "the next run gets {}, or less when that much is not free",
            bytes(next)
        )
    })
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
            RunKind::Rust(_) | RunKind::Go(_) | RunKind::Suite(_) => match work.filter {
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
    serde_json::to_vec(&value)
        .ok()
        .map(|bytes| fastgate_base::hex::encode(Sha256::digest(bytes)))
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

#[cfg(test)]
mod tests;
