//! Sizes the pools of copies that a run's workers use, before launch. The queue charges the
//! original grant even when the runner gives part of it to external processes.
use super::funding::{Budget, known_least};
use crate::frame::spec::Failure;
use crate::frame::worker::DatabaseWork;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::Lease;
use fastgate_run::{contract::Filter, session::resource_order};
use fastgate_schedule::Request;
use fastgate_workspace::config::Loaded;

/// Allow the same amount per worker as the native Python runner.
const PROCESS: u64 = 1 << 30;

/// One private controller and its workers, which take one copy each.
#[derive(Clone)]
struct Pool {
    target: String,
    min: u32,
    max: u32,
    cost: u64,
}

struct Pools {
    groups: Vec<Pool>,
    mixed: bool,
    runner: u64,
}

#[derive(Default)]
struct Split {
    copies: std::collections::BTreeMap<String, u32>,
    /// What the copies take.
    bytes: u64,
    protected: u64,
}

fn selected<'a>(
    loaded: &'a Loaded,
    selection: &'a [String],
    filter: Option<&'a Filter>,
) -> impl Iterator<Item = &'a str> {
    selection
        .iter()
        .flat_map(|name| loaded.config.graph.leaves(name).into_iter().flatten())
        .filter(move |job| resource_order::selected(loaded, &job.id, filter))
        .map(|job| job.id.run_name())
}

/// The pools of the selected targets, or `None` when none of them takes a range of copies.
fn pools(
    loaded: &Loaded,
    selection: &[String],
    checkers: bool,
    filter: Option<&Filter>,
    runner: u64,
) -> Option<Pools> {
    if loaded.project.resource.is_empty() {
        return None;
    }
    let mut mixed = checkers;
    let mut groups = Vec::new();
    for name in selected(loaded, selection, filter) {
        let run = &loaded.config.runs[name];
        if let Some((min, max)) = loaded.copy_range(run)
            && let Some(cost) = loaded.pool_memory(run)
        {
            groups.push(Pool {
                target: name.into(),
                min,
                max: if run.kind.parallel() { max } else { max.min(2) },
                cost,
            });
        } else {
            mixed = true;
        }
    }
    (!groups.is_empty()).then_some(Pools {
        groups,
        mixed,
        runner,
    })
}

/// The least the pools need is more than the run may have.
fn no_room(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::NO_WORKER_ROOM, cause).boxed()
}

fn overflow() -> Box<Diagnostic> {
    no_room("worker pool memory exceeds the supported range")
}

impl Pools {
    /// Minimum external bytes and a separate allowance for the runner.
    fn costs(&self) -> fastgate_diag::Result<(u64, u64)> {
        let mut external = 0u64;
        let mut processes = if self.mixed { 2 * PROCESS } else { 0 };
        for pool in &self.groups {
            let n = u64::from(pool.min);
            external = external
                .checked_add(pool.cost.checked_mul(n).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
            processes = processes.checked_add(n * PROCESS).ok_or_else(overflow)?;
        }
        Ok((external, processes))
    }

    fn minimum(&self) -> fastgate_diag::Result<u64> {
        let (external, processes) = self.costs()?;
        external
            .checked_add(self.runner.max(processes))
            .ok_or_else(overflow)
    }

    /// Reserve all minima first. The rest is divided evenly between the controllers. In a mixed
    /// run leave half for compilation where possible.
    fn split(&self, bytes: u64, threads: u32) -> fastgate_diag::Result<Split> {
        let (external, processes) = self.costs()?;
        let minimum = external
            .checked_add(processes.max(self.runner))
            .ok_or_else(overflow)?;
        let extra = bytes.checked_sub(minimum).ok_or_else(|| {
            no_room(format!(
                "worker pools need at least {minimum} bytes, got {bytes}"
            ))
        })? / self.groups.len() as u64;
        let process_room = (bytes - external - processes) / self.groups.len() as u64;
        let half = bytes / 2 / self.groups.len() as u64;
        let mut result = Split {
            protected: processes,
            ..Default::default()
        };
        for pool in &self.groups {
            let mut count = pool.max.min(threads.saturating_add(1)).max(pool.min);
            // A measured runner need can cover the new Python process,
            // but it can never fund an extra external server.
            let room =
                u64::from(pool.min) + (extra / pool.cost).min(process_room / (pool.cost + PROCESS));
            count = u64::from(count).min(room) as u32;
            if self.mixed {
                count = u64::from(count).min(half / pool.cost) as u32;
                count = count.max(pool.min);
            }
            result.bytes += u64::from(count) * pool.cost;
            result.protected += u64::from(count - pool.min) * PROCESS;
            result.copies.insert(pool.target.clone(), count);
        }
        result.protected = result.protected.max(self.runner);
        Ok(result)
    }

    /// Keep as much forecast headroom as the actual grant supports
    /// after mandatory charges, before choosing any optional workers.
    fn settle(&mut self, grant: u64, fixed: u64) -> fastgate_diag::Result<()> {
        let (base, _) = self.costs()?;
        self.runner = self
            .runner
            .min(grant.saturating_sub(fixed).saturating_sub(base));
        Ok(())
    }

    fn ask(
        &self,
        ask: &mut fastgate_schedule::Ask,
        ceiling: u64,
        fixed: u64,
    ) -> fastgate_diag::Result<u64> {
        let (base, processes) = self.costs()?;
        let minimum = self.minimum()?;
        let floor = minimum.checked_add(fixed).ok_or_else(overflow)?;
        if floor > ceiling {
            return Err(no_room(format!(
                "worker pools need at least {floor} bytes but the memory ceiling is {ceiling} bytes"
            )));
        }
        let mut maximum = 0u64;
        let mut controller = 0u64;
        let mut each = 0u64;
        for pool in &self.groups {
            ask.threads_min = ask.threads_min.max(pool.min - 1);
            maximum = maximum.saturating_add(pool.cost.saturating_mul(u64::from(pool.max)));
            controller = controller.saturating_add(pool.cost + PROCESS);
            each = each.saturating_add(pool.cost);
        }
        ask.add_memory(base, ceiling);
        ask.memory = ask.memory.max(minimum);
        if let Some(growth) = &mut ask.grow {
            // The copies and their processes always need their part. What an earlier run used is
            // waited for a while, and `settle` then lowers it to what the grant holds.
            let services = base.saturating_add(fixed);
            growth.min_memory = services.saturating_add(processes);
            growth.known = known_least(growth.known.max(self.runner), services, ceiling);
            growth.base = controller.saturating_add(fixed);
            growth.per_thread = growth
                .per_thread
                .max(PROCESS)
                .saturating_add(each)
                .min(ceiling);
            growth.most = growth
                .most
                .saturating_add(maximum)
                .saturating_add(fixed)
                .min(ceiling);
        }
        Ok(minimum)
    }
}

pub(in crate::commands) fn require_room(
    loaded: &Loaded,
    selection: &[String],
    filter: Option<&Filter>,
    checkers: bool,
    history: Option<&fastgate_queue::history::WorkloadHistory>,
    request: &mut Request,
    queue: &fastgate_queue::Queue,
) -> Result<u64, Failure> {
    let budget = Budget::selected(loaded, selection, filter)?;
    let mut reserve = 0;
    let mut protected = 0;
    if let Some(mut pool) = pools(loaded, selection, checkers, filter, 0) {
        let (threads, ceiling) = queue.stable_capacity(request)?;
        // Only observed use is a floor that must fit. An older record of a
        // stop can count external servers as runner memory.
        if let Some(history) = history {
            pool.runner = history.observed().unwrap_or(0);
            let wanted = request.ask.grow.map_or(0, |growth| growth.wanted);
            protected = history
                .wants()
                .unwrap_or(0)
                .min(request.ask.memory.max(wanted))
                .max(pool.runner);
        }
        reserve = pool.ask(&mut request.ask, ceiling, budget.minimum())?;
        // The smallest pool waits for a thread for each worker where it can ever get them. Its
        // workers are processes, so on fewer threads they share those.
        let ask = &mut request.ask;
        ask.threads_min = ask.threads_min.min(threads).min(ask.threads_max).max(1);
    }
    budget.require(loaded, request, queue, reserve)?;
    Ok(protected)
}

pub(in crate::commands) fn reserve(
    loaded: &Loaded,
    selection: &[String],
    filter: Option<&Filter>,
    checkers: bool,
    runner: u64,
    lease: &mut Lease,
) -> Result<Option<DatabaseWork>, Failure> {
    let containers = Budget::selected(loaded, selection, filter)?;
    let mut pool = pools(loaded, selection, checkers, filter, runner);
    if let Some(pool) = pool.as_mut().filter(|_| runner > 0) {
        pool.settle(lease.memory(), containers.minimum())?;
    }
    let minimum = pool.as_ref().map_or(Ok(0), Pools::minimum)?;
    let share = containers.share(lease, minimum)?;
    let split = pool.as_ref().map_or(Ok(Split::default()), |pool| {
        pool.split(lease.memory().saturating_sub(share.bytes), lease.threads())
    })?;
    lease.reserve_copies(split.bytes + share.bytes)?;
    if pool.is_none() && share.case_copies.get() == 1 {
        return Ok(None);
    }
    Ok(Some(DatabaseWork {
        resources: share.bytes + split.bytes,
        pool_bytes: split.bytes,
        protected: split.protected,
        copies: split.copies,
        case_copies: share.case_copies,
        targets: selection.to_vec(),
    }))
}

/// Whether `lease` and `databases` already cover every service and copy pool that `targets` need.
pub(in crate::commands) fn covers_targets(
    loaded: &Loaded,
    home: &fastgate_store::Home,
    project: &fastgate_store::ProjectId,
    targets: &[String],
    lease: &Lease,
    databases: Option<&DatabaseWork>,
) -> Result<bool, Failure> {
    if loaded.project.resource.is_empty() || targets.is_empty() {
        return Ok(true);
    }
    let budget = Budget::selected(loaded, targets, None)?;
    let pool = pools(loaded, targets, false, None, 0);
    if budget.bytes == 0 && !budget.has_pools() && pool.is_none() {
        return Ok(true);
    }
    let grant = super::Grant::new(loaded, home, project, Some((lease, databases)));
    if !budget.covered_by(
        loaded,
        project,
        lease,
        fastgate_run::session::ResourceGrant::memory(&grant),
    )? {
        return Ok(false);
    }
    if let Some(pool) = pool {
        let Some(db) = databases else {
            return Ok(false);
        };
        if !pool
            .groups
            .iter()
            .all(|g| db.copies.contains_key(&g.target))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
