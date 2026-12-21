//! Size private pytest pools before launch. The queue charges the original
//! grant even when the runner gives part of it to external processes.
use crate::commands::resources::funding::Budget;
use crate::commands::run::selected_leaves;
use crate::frame::spec::Failure;
use crate::frame::worker::DatabaseWork;
use fastgate_diag::{Diagnostic, codes::db as code};
use fastgate_queue::Lease;
use fastgate_schedule::Request;
use fastgate_workspace::config::{Loaded, SuiteTool};

/// Allow the same amount per worker as the native Python runner.
const PROCESS: u64 = 1 << 30;

/// One private controller and its workers. The broker sets the same
/// connection grant for every worker. Recipes use the global copy allowance.
#[derive(Clone)]
struct Pool {
    target: Option<String>,
    min: u32,
    max: u32,
    cost: u64,
}

pub(super) struct Pools {
    groups: Vec<Pool>,
    shared: u64,
    mixed: bool,
}

#[derive(Default)]
pub(super) struct Split {
    pub(super) broker_workers: u32,
    pub(super) copies: std::collections::BTreeMap<String, u32>,
    pub(super) resources: u64,
    pub(super) external: u64,
}

pub(super) fn pools(
    loaded: &Loaded,
    selection: &[String],
    checkers: bool,
) -> fastgate_diag::Result<Option<Pools>> {
    if loaded.project.database.is_empty() && loaded.project.resource.is_empty() {
        return Ok(None);
    }
    let mut mixed = checkers;
    let mut layouts = std::collections::BTreeSet::new();
    let mut groups = Vec::new();
    let mut broker = None;
    let mut shard = || -> fastgate_diag::Result<u64> {
        match broker {
            Some(cost) => Ok(cost),
            None => Ok(*broker.insert(super::served::shard(loaded)?)),
        }
    };
    for (name, kind) in selected_leaves(&loaded.config, selection) {
        let run = &loaded.config.runs[name];
        if let Some((min, max)) = loaded.copy_range(run) {
            let cap = kind.thread_cap().map_or(max, |t| t.get().saturating_add(1));
            groups.push(Pool {
                target: Some(name.into()),
                min,
                max: max.min(cap),
                cost: loaded.container_memory(),
            });
        } else if matches!(
            kind.suite().map(|s| &s.tool),
            Some(SuiteTool::Pytest {
                database: Some(_),
                ..
            })
        ) {
            let workers = kind.thread_cap().map_or(15, |t| t.get().min(15));
            groups.push(Pool {
                target: None,
                min: 2,
                max: workers + 1,
                cost: shard()?,
            });
        } else {
            mixed = true;
            if let Some(name) = &run.database {
                let db = &loaded.project.database[name].value;
                layouts.insert((
                    &db.image.value,
                    &db.settings,
                    &db.initdb_args,
                    db.shards.value,
                ));
            }
        }
    }
    if groups.is_empty() {
        return Ok(None);
    }
    let shards: u64 = layouts.iter().map(|layout| u64::from(layout.3)).sum();
    // Ordinary database targets can accompany a recipe without any broker pool.
    let shared = if shards == 0 {
        0
    } else {
        shards.checked_mul(shard()?).ok_or_else(overflow)?
    };
    Ok(Some(Pools {
        groups,
        shared,
        mixed,
    }))
}

pub(super) fn refused(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&code::BAD_STATE, cause).boxed()
}

fn overflow() -> Box<Diagnostic> {
    refused("worker pool memory exceeds the supported range")
}

impl Pools {
    pub(super) fn minimum(&self) -> fastgate_diag::Result<u64> {
        let fixed = self
            .shared
            .checked_add(if self.mixed { 2 * PROCESS } else { 0 })
            .ok_or_else(overflow)?;
        self.groups.iter().try_fold(fixed, |bytes, pool| {
            pool.cost
                .checked_add(PROCESS)
                .and_then(|cost| cost.checked_mul(u64::from(pool.min)))
                .and_then(|need| bytes.checked_add(need))
                .ok_or_else(overflow)
        })
    }

    /// Reserve all minima first. The rest is divided evenly as for broker
    /// controllers. In a mixed run leave half for compilation where possible.
    pub(super) fn split(&self, bytes: u64, threads: u32) -> fastgate_diag::Result<Split> {
        let minimum = self.minimum()?;
        let extra = bytes.checked_sub(minimum).ok_or_else(|| {
            refused(format!(
                "worker pools need at least {minimum} bytes, got {bytes}"
            ))
        })? / self.groups.len() as u64;
        let half = (bytes / 2).saturating_sub(self.shared) / self.groups.len() as u64;
        let mut result = Split {
            external: self.shared,
            ..Default::default()
        };
        for pool in &self.groups {
            let mut count = pool.max.min(threads.saturating_add(1));
            if count < pool.min {
                return Err(refused(format!(
                    "worker pool needs at least {} threads, granted {threads}",
                    pool.min - 1
                )));
            }
            let room = u64::from(pool.min) + extra / (pool.cost + PROCESS);
            count = u64::from(count).min(room) as u32;
            if self.mixed {
                count = u64::from(count).min(half / pool.cost) as u32;
                count = count.max(pool.min);
            }
            let charge = u64::from(count) * pool.cost;
            result.external += charge;
            if let Some(name) = &pool.target {
                result.copies.insert(name.clone(), count);
                result.resources += charge;
            } else {
                result.broker_workers = result.broker_workers.max(count - 1);
            }
        }
        Ok(result)
    }

    fn ask(
        &self,
        ask: &mut fastgate_schedule::Ask,
        ceiling: u64,
        fixed: u64,
    ) -> fastgate_diag::Result<u64> {
        let minimum = self.minimum()?;
        let floor = minimum.checked_add(fixed).ok_or_else(overflow)?;
        if floor > ceiling {
            return Err(refused(format!(
                "worker pools need at least {floor} bytes but the memory ceiling is {ceiling} bytes"
            )));
        }
        let mut base = self.shared;
        let mut maximum = self.shared;
        let mut controller = self.shared;
        let mut each = 0u64;
        for pool in &self.groups {
            ask.threads_min = ask.threads_min.max(pool.min - 1);
            base += pool.cost * u64::from(pool.min);
            maximum = maximum.saturating_add(pool.cost.saturating_mul(u64::from(pool.max)));
            controller = controller.saturating_add(pool.cost + PROCESS);
            each = each.saturating_add(pool.cost);
        }
        ask.memory = ask.memory.saturating_add(base).min(ceiling).max(minimum);
        if let Some(growth) = &mut ask.grow {
            growth.min_memory = floor;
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
    filter: Option<&fastgate_run::contract::Filter>,
    checkers: bool,
    request: &mut Request,
    queue: &fastgate_queue::Queue,
) -> Result<(), Failure> {
    let budget = Budget::selected(loaded, selection, filter)?;
    let mut reserve = 0;
    if let Some(pool) = pools(loaded, selection, checkers)? {
        let (threads, ceiling) = queue.stable_capacity(request)?;
        reserve = pool.ask(&mut request.ask, ceiling, budget.minimum())?;
        if request.ask.threads_min > threads.min(request.ask.threads_max) {
            return Err(refused(format!(
                "worker pools need at least {} threads",
                request.ask.threads_min
            ))
            .into());
        }
    }
    budget.require(request, queue, reserve)
}

pub(in crate::commands) fn reserve(
    loaded: &Loaded,
    selection: &[String],
    filter: Option<&fastgate_run::contract::Filter>,
    checkers: bool,
    lease: &mut Lease,
) -> Result<Option<DatabaseWork>, Failure> {
    let containers = Budget::selected(loaded, selection, filter)?;
    let Some(pool) = pools(loaded, selection, checkers)? else {
        lease.reserve_copies(containers.fit(lease.memory())?)?;
        return Ok(None);
    };
    let resources = containers.fit_after(lease.memory(), pool.minimum()?)?;
    let split = pool.split(lease.memory().saturating_sub(resources), lease.threads())?;
    if split.broker_workers > 0 {
        lease.reserve_external_memory(split.external + resources)?;
    } else {
        lease.reserve_copies(split.external + resources)?;
    }
    Ok(Some(DatabaseWork {
        resources: resources + split.resources,
        copies: split.copies,
        filter: filter.cloned(),
        targets: selection.to_vec(),
        checkers,
    }))
}

#[cfg(test)]
mod tests;
