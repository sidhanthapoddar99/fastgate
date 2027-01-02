//! The queue forecasts the whole run from complete results for the same selection.

use super::{Failure, Queue, Request, RunKind, Work, selected_leaves};
use fastgate_base::env::TOOL_WIDTH_ENV_NAMES;
use fastgate_base::format::bytes;
use fastgate_diag::Diagnostic;
use fastgate_queue::Finished;
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_run::contract::Filter;
use fastgate_schedule::model::Pace;
use fastgate_store::Home;
use sha2::{Digest, Sha256};

mod stopped;

pub(in crate::commands) use stopped::{Raise, Stopped};

pub(super) fn load(
    queue: &Queue,
    home: &Home,
    work: &Work<'_>,
    request: &mut Request,
    warnings: &mut Vec<Diagnostic>,
) -> Result<(Option<WorkloadHistory>, Option<String>), Failure> {
    let Some(key) = key(work, request) else {
        request.pace = filtered_pace(home, work);
        return Ok((None, None));
    };
    let first = (request.ask.memory, stopped::width(queue, request)?);
    let history = queue.size_from_history(request, &key)?;
    warnings.extend(stopped::narrower(&history, first.1, request));
    let why = asks_because(&history, first.0, request);
    Ok((Some(history), why))
}

/// An edit has no queue history per search string. Look up its timing only for a tool
/// that takes its width at launch. A missing hint must never hold up an edit.
fn filtered_pace(home: &Home, work: &Work<'_>) -> Option<Pace> {
    use fastgate_analytics::timings;
    let [name] = work.picked.targets.as_slice() else {
        return None;
    };
    let filter @ Filter::Holds(_) = work.filter? else {
        return None;
    };
    let config = &work.loaded.config;
    let kind = &config.runs[name].kind;
    if work.audit || work.write_cap.is_some() || !kind.parallel() || !kind.keeps_width() {
        return None;
    }
    if fastgate_run::session::kept_filter(config, filter) != *filter {
        return None;
    }
    // Even simultaneous readers briefly contend while opening the WAL. Losing the
    // first run's pace would hide its release from every run waiting behind it.
    let wait = std::time::Duration::from_millis(5);
    let reader = timings::open_reader_within(home.root(), wait).ok()??;
    let text = filter.shown(str::to_owned);
    let sample = timings::filtered_pass(&reader, work.project.as_str(), name, &text);
    let (wall, cpu) = sample.ok()??;
    Pace::new(
        fastgate_base::time::millis(wall),
        cpu.as_micros().try_into().ok()?,
    )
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

/// The history of a gate, kept under the tests it runs, and the warning when it gets fewer threads
/// for what that history says. It can use `width` of them.
pub(in crate::commands::run) fn gate(
    queue: &Queue,
    work: &Work<'_>,
    width: u32,
    request: &mut Request,
) -> Result<Option<(WorkloadHistory, Option<Diagnostic>)>, Failure> {
    let Some(key) = key(work, request) else {
        return Ok(None);
    };
    let width = stopped::width(queue, request)?.min(width);
    let history = queue.size_gate_from_history(request, &key)?;
    let narrower = stopped::narrower(&history, width, request);
    Ok(Some((history, narrower)))
}

/// A run whose report judged every selected case, so its peak is the peak of the whole work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Judged {
    exit: u8,
    disk_jobs: Option<u32>,
    /// The targets that reused an earlier pass, for all of their parts or for some.
    reused: Vec<String>,
    /// Go's own cache answered cases, which used no memory.
    cached: bool,
}

impl Judged {
    /// `None` for a run that says less: one that was stopped, could not run, or failed to build.
    /// A run with failed tests counts only when the report shows a result for every case.
    pub(super) fn read(doc: &serde_json::Value, exit: u8) -> Option<Self> {
        let targets = judged_targets(doc, exit)?;
        let reused = targets
            .iter()
            .filter(|target| !ran_whole(target))
            .filter_map(|target| Some(target["name"].as_str()?.to_owned()))
            .collect();
        let cached = targets.iter().any(cached_by_go);
        Some(Self {
            exit,
            disk_jobs: disk_jobs(targets),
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

fn judged_targets(doc: &serde_json::Value, exit: u8) -> Option<&[serde_json::Value]> {
    let targets = doc["targets"].as_array()?;
    match exit {
        0 => Some(targets),
        1 if nothing_left(&doc["stopped"]) && targets.iter().all(every_case_ran) => Some(targets),
        _ => None,
    }
}

pub(in crate::commands) fn gate_disk_jobs(doc: &serde_json::Value, exit: u8) -> Option<u32> {
    disk_jobs(judged_targets(doc, exit)?)
}

/// A queue thread count can differ from the jobs Cargo actually got. Keep only
/// one steady compiler width, with no RAM load already in the measured peak.
fn disk_jobs(targets: &[serde_json::Value]) -> Option<u32> {
    let mut width = None;
    for target in targets {
        if target["build_placement"] == "ram" {
            return None;
        }
        let jobs = &target["compiler_jobs"];
        if jobs.is_null() {
            continue;
        }
        let start = u32::try_from(jobs["start"].as_u64()?).ok()?;
        if start == 0
            || jobs["most"] != start
            || !matches!(target["build_placement"].as_str(), Some("disk" | "lane"))
            || width.is_some_and(|n| n != start)
        {
            return None;
        }
        width = Some(start);
    }
    width
}

/// Record the unadjusted peak before a thread loan is subtracted. The
/// compiler width comes from the completed targets, not the queue grant.
pub(in crate::commands) fn record_disk(
    lease: &fastgate_queue::Lease,
    jobs: Option<u32>,
    kernel_peak: Option<u64>,
    sample: &MeasuredRun,
) {
    if let (Some(jobs), Some(_)) = (jobs, kernel_peak) {
        let project = &lease.record().ticket.who.project;
        let _ = lease
            .store()
            .record_build_peak(project, jobs, sample.clone());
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
    if let Some(judged) = judged
        && let Some(sample) = MeasuredRun::judged(finished, judged.exit.into())
    {
        record_disk(
            lease,
            judged.disk_jobs,
            finished.kernel_memory_peak,
            &sample,
        );
        let Some(history) = history else { return };
        let sample = sample.without_loan(lease).started_on(lease.threads());
        let _ = if judged.fresh(picked) {
            // A complete red run still teaches its memory use, but cannot prove a wider start.
            let threads = threads.map(|held| {
                if judged.exit == 0 {
                    held
                } else {
                    lease.threads()
                }
            });
            let sample = if judged.exit == 0 {
                sample
            } else {
                sample.without_cases()
            };
            history.record_whole(sample, threads.filter(|_| !judged.cached))
        } else {
            history.record_pass(sample)
        };
    }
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
