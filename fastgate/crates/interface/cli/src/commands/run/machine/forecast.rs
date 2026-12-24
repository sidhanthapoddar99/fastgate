//! The queue forecasts the whole run from complete results for the same selection.

use super::{Failure, Queue, Request, RunKind, Work, selected_leaves};
use fastgate_base::env::TOOL_WIDTH_ENV_NAMES;
use fastgate_base::format::bytes;
use fastgate_queue::Finished;
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_run::contract::Filter;
use sha2::{Digest, Sha256};
use std::time::Duration;

pub(super) fn load(
    queue: &Queue,
    work: &Work<'_>,
    request: &mut Request,
) -> Result<(Option<WorkloadHistory>, Option<String>), Failure> {
    let Some(key) = key(work, request) else {
        return Ok((None, None));
    };
    let first = request.ask.memory;
    let history = queue.size_from_history(request, &key)?;
    let why = asks_because(&history, first, request);
    Ok((Some(history), why))
}

/// Why `request` asks or waits for more memory than the `first` run of its kind, or `None` when
/// the earlier runs changed neither.
fn asks_because(history: &WorkloadHistory, first: u64, request: &Request) -> Option<String> {
    let known = request.ask.grow.map_or(0, |growth| growth.known);
    // The queue starts an ask it sized itself from three quarters of it.
    if request.ask.memory <= first && known <= first - first / 4 {
        return None;
    }
    let (stopped, used) = history.shown();
    let stopped = stopped.map(|cap| {
        let cap = bytes(cap);
        format!("an earlier run was stopped at its limit of {cap}")
    });
    let used = used.map(|peak| format!("an earlier run used {}", bytes(peak)));
    let shown: Vec<_> = stopped.into_iter().chain(used).collect();
    (!shown.is_empty()).then(|| shown.join(", and "))
}

/// The history of a gate, kept under the tests it runs.
pub(in crate::commands::run) fn gate(
    queue: &Queue,
    work: &Work<'_>,
    request: &mut Request,
) -> Result<Option<WorkloadHistory>, Failure> {
    let Some(key) = key(work, request) else {
        return Ok(None);
    };
    Ok(Some(queue.size_gate_from_history(request, &key)?))
}

/// What a gate asks for that runs in the place of one that was stopped at its own memory limit. All
/// of it is the runner's own, without the services beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::commands) struct Raise {
    /// The memory that the stopped gate had.
    pub had: u64,
    pub least: u64,
}

impl Raise {
    /// At least twice what the gate had that `lease` granted, and at most what its limits allow.
    /// `None` when it had about that much already.
    pub(in crate::commands) fn after(
        queue: &Queue,
        asked: &Request,
        lease: &fastgate_queue::Lease,
    ) -> Option<Self> {
        let most = queue.most_memory(asked).ok()?;
        let (had, services) = (lease.most_memory(), lease.external_memory());
        fastgate_queue::worth_waiting(had.saturating_add(services), most).then(|| Self {
            had,
            least: had.saturating_mul(2).min(most.saturating_sub(services)),
        })
    }

    pub(in crate::commands::run) fn apply(
        self,
        queue: &Queue,
        request: &mut Request,
    ) -> Result<(), Failure> {
        let most = queue.most_memory(request)?;
        let least = self.least.min(most);
        request.ask.memory = request.ask.memory.max(least);
        // The queue may start an ask it sized itself on less, but not at once on less than this.
        if let Some(growth) = &mut request.ask.grow {
            let waits = fastgate_queue::worth_waiting(least, most);
            let known = if waits { least } else { self.had.min(most) };
            growth.known = growth.known.max(known);
        }
        Ok(())
    }
}

/// A run whose report judged every selected case, so its peak is the peak of the whole work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Judged {
    exit: u8,
    /// The targets that reused an earlier pass, for all of their parts or for some.
    reused: Vec<String>,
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
        let reused = targets
            .iter()
            .filter(|target| !ran_whole(target))
            .filter_map(|target| Some(target["name"].as_str()?.to_owned()))
            .collect();
        let cached = targets.iter().any(cached_by_go);
        whole.then_some(Self {
            exit,
            reused,
            cached,
        })
    }

    /// Whether the run did all the work of the targets `picked` itself. The report also holds the
    /// targets that stored passes answered before the run asked the queue. They are no part of the
    /// work its history is kept for.
    fn fresh(&self, picked: &[String]) -> bool {
        !picked.iter().any(|name| self.reused.contains(name))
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

/// Teaches the next run of the targets `picked` what this one used, and what each of its `threads`
/// did, when they are known.
pub(super) fn record(
    history: Option<WorkloadHistory>,
    finished: &Finished,
    judged: Option<Judged>,
    (picked, threads): (&[String], Option<u32>),
    lease: &fastgate_queue::Lease,
) {
    if let (Some(history), Some(judged)) = (history, judged)
        && let Some(sample) = MeasuredRun::judged(finished, judged.exit.into())
    {
        let sample = sample.without_loan(lease);
        let _ = if judged.fresh(picked) {
            history.record_whole(sample, threads.filter(|_| !judged.cached))
        } else {
            history.record_pass(sample)
        };
    }
}

/// After a run was stopped at its own cap: records the stop, and says what the next run asks for.
/// `None` when the run was not stopped there, or nothing would make the next run ask for more.
/// `limit` is how long a run of these targets may wait in all.
pub(in crate::commands) fn after_stop(
    queue: &Queue,
    (asked, limit): (&Request, Duration),
    history: Option<&WorkloadHistory>,
    finished: &Finished,
    lease: &fastgate_queue::Lease,
) -> Option<String> {
    if !finished.stopped_at_cap() || queue.child_memory_budget().is_some() {
        return None;
    }
    let most = queue.most_memory(asked).ok()?;
    let cap = lease.most_memory();
    let lends = queue.limits.lends;
    let recorded = history.and_then(|history| history.record_runner_stop(lease, lends).ok());
    // The next run goes by all that earlier ones showed, not by this stop alone.
    let least = cap.max(history.map_or(0, |history| history.least(u64::MAX)));
    let wants = history.and_then(WorkloadHistory::wants).unwrap_or(0);
    // Services beside the runner take their part of what the run may get.
    let services = lease.external_memory();
    if !fastgate_queue::worth_waiting(least.saturating_add(services), most) {
        let who = if least > cap {
            "an earlier run"
        } else {
            "the run"
        };
        return Some(format!(
            "{who} already had {}, about the most its limits allow. Allow it more with a larger \
             `[share] memory`, or run it on fewer threads (`[share] cpu`, or `parallel = false` on \
             the target)",
            bytes(least)
        ));
    }
    recorded.map(|()| {
        let most = most.saturating_sub(services);
        let waits = fastgate_queue::known_for(queue.limits.starve_after, limit);
        let waits = u64::try_from(waits.as_millis()).unwrap_or(u64::MAX);
        format!(
            "the next run waits up to {} for {}, and gets {} when that much is free",
            fastgate_base::format::duration(waits),
            bytes(least),
            bytes(cap.saturating_mul(2).max(wants).min(most))
        )
    })
}

/// What the history of this run is kept under: its work, which of its targets keep to one thread or
/// leave it, and the thread limits the user set. What a run on more threads took says little about
/// the next one, so a new limit starts a new history.
fn key(work: &Work<'_>, request: &Request) -> Option<String> {
    let targets = work.picked.targets.as_slice();
    let own: Vec<_> = selected_leaves(&work.loaded.config, targets)
        .filter_map(|(name, kind)| match kind {
            // The work of one command names its width already. That of a split target does not.
            RunKind::Command { .. } if targets == [name] => None,
            RunKind::Command { .. } => kind.parallel().then_some((name, true)),
            kind => (!kind.parallel()).then_some((name, false)),
        })
        .collect();
    let shares = [request.cap, request.checkout_cap].map(|cap| (cap.threads, cap.threads_percent));
    let mut key = format!("{}:{}", request.target, workload(work)?);
    if !own.is_empty() || shares != [(None, None); 2] {
        key.push(':');
        key.push_str(&digest(work, &("threads-v1", own, shares))?);
    }
    Some(key)
}

fn workload(work: &Work<'_>) -> Option<String> {
    if work.write_cap.is_some() {
        return None;
    }
    if let [name] = work.picked.targets.as_slice() {
        let kind = &work.loaded.config.runs[name].kind;
        return match kind {
            RunKind::Command { .. } if work.filter.is_some() => None,
            RunKind::Command { junit, .. } if kind.parallel() => {
                let run = &work.loaded.config.runs[name];
                let overrides = TOOL_WIDTH_ENV_NAMES.map(|key| run.env.get(key));
                digest(work, &("command-width-v2", name, junit, overrides))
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
