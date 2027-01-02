//! Match service width by the checks a run needs, even across commands.

use super::super::{RunKind, selected_leaves, test_target};
use super::{Failure, Filter, Queue, Request, Work, WorkloadHistory};
use crate::commands::{ladder::TARGET, resources::funding};
use fastgate_base::env::TOOL_WIDTH_ENV_NAMES;
use sha2::{Digest, Sha256};

/// Keep the history key until we know if the work needs services.
pub(in crate::commands::run) struct Source {
    pub(super) key: Key,
    pub(super) history: WorkloadHistory,
}

/// Keep stops, timings and new observations with their own command. Only runner
/// width can be learned from a different command for the same tests.
pub(in crate::commands::run) fn fund(
    queue: &Queue,
    work: &Work<'_>,
    request: &mut Request,
    source: Option<Source>,
) -> Result<Option<WorkloadHistory>, Failure> {
    funding::require_room(
        work.loaded,
        &work.picked.targets,
        work.filter,
        request,
        queue,
        source.as_ref().map(|source| &source.history),
    )?;
    let Some(source) = source else {
        return Ok(None);
    };
    if request.ask.service_bytes > 0
        && work.filter.is_none()
        && !source.history.was_stopped()
        && request
            .ask
            .grow
            .is_some_and(|growth| growth.proven.is_none())
    {
        let exact = work.picked.targets.as_slice();
        if !source.key.learn(queue, work, request, exact)?
            && work.selection.len() != exact.len()
            && let Some(full) = signature(work, request, work.selection)
        {
            full.learn(queue, work, request, work.selection)?;
        }
    }
    Ok(Some(source.history))
}

/// Command-independent part of a workload name. Old records use the same
/// selection and limits after the command's target.
pub(super) struct Key(String);

impl Key {
    pub(super) fn for_target(&self, target: &str) -> String {
        format!("{target}:{}", self.0)
    }

    /// Stop at the first usable measurement or memory stop. Light tests in a
    /// full run can hide expensive workers left after reuse, so its average
    /// can raise the cold price of those workers but cannot lower it.
    fn learn(
        &self,
        queue: &Queue,
        work: &Work<'_>,
        request: &mut Request,
        targets: &[String],
    ) -> Result<bool, Failure> {
        let exact = targets.len() == work.picked.targets.len();
        let tests = test_target(work.loaded, targets);
        let Some(growth) = &mut request.ask.grow else {
            return Ok(false);
        };
        for target in [TARGET, tests.as_str(), "gate"] {
            if exact && target == request.target {
                continue;
            }
            let name = self.for_target(target);
            let other = queue
                .store
                .workload_history(&request.project, &name, request.class)?;
            if other.was_stopped() {
                return Ok(true);
            }
            other.service_width(growth);
            if growth.proven.is_some() {
                if !exact {
                    growth.proven = None;
                    growth.measured = growth.measured.max(growth.per_thread);
                }
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Which targets keep to one thread or leave it, and the thread limits the user
/// set, distinguish workloads even when they have the same selection.
pub(super) fn key(work: &Work<'_>, request: &Request) -> Option<Key> {
    signature(work, request, &work.picked.targets)
}

fn signature(work: &Work<'_>, request: &Request, targets: &[String]) -> Option<Key> {
    let own: Vec<_> = selected_leaves(&work.loaded.config, targets)
        .filter_map(|(name, kind)| match kind {
            // The work of one command names its width already. That of a split target does not.
            RunKind::Command { .. } if targets == [name] => None,
            RunKind::Command { .. } => kind.parallel().then_some((name, true)),
            kind => (!kind.parallel()).then_some((name, false)),
        })
        .collect();
    let shares = [request.cap, request.checkout_cap].map(|cap| (cap.threads, cap.threads_percent));
    let mut key = workload(work, targets)?;
    if !own.is_empty() || shares != [(None, None); 2] {
        key.push(':');
        key.push_str(&digest(work, &("threads-v1", own, shares))?);
    }
    Some(Key(key))
}

fn workload(work: &Work<'_>, targets: &[String]) -> Option<String> {
    if work.write_cap.is_some() {
        return None;
    }
    if let [name] = targets {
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
            _ => selection(work, targets),
        };
    }
    selection(work, targets)
}

fn selection(work: &Work<'_>, targets: &[String]) -> Option<String> {
    if work.filter.is_some() {
        return None;
    }
    digest(work, &("run-v1", targets, &work.picked.rust_scopes))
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
