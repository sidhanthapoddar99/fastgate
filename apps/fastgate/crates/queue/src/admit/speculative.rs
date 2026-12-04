//! Lifecycle fences for the optional lane, shared by admission and cache publication.

mod fence;
mod retire;
#[cfg(test)]
mod tests;

use super::{Queue, Request};
use crate::machine;
use crate::model::{Cap, Class, Registration, RunId};
use crate::store::{Scan, Stage, Store};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_home::{Area, flock::FileLock};
use std::path::Path;
use std::time::Instant;

const MIN_THREADS: u32 = 8;
const MIN_MEMORY: u64 = 16 << 30;
const FLOOR: &str = "the speculative lane needs at least 8 threads and 16 GiB";

/// Keeps an optional workload that is not yet admitted behind this foreground request.
#[must_use]
pub struct Foreground {
    _lock: Option<FileLock>,
}

impl Queue {
    /// Install the foreground interlock when the user explicitly enables the service.
    pub fn prepare_speculative(&self) -> Result<()> {
        let _admission = self.store.admission()?;
        fence::open(&self.store, true)?;
        Ok(())
    }

    /// Check the effective machine floor and availability of an independently owned scope.
    pub fn speculative_supported(&self) -> Result<bool> {
        Ok(self.speculative_blocker()?.is_none())
    }

    /// Check whether this caller can ever use the speculative lane under the current limits.
    /// Admission rechecks this before publishing the ticket.
    pub fn check_speculative_capacity(&self, run: &RunId) -> Result<()> {
        match self.speculative_blocker()? {
            Some(why) => Err(capability_refusal(run, &why)),
            None => Ok(()),
        }
    }

    /// Check the project and checkout cap for a full postsubmit run.
    /// Small individual requests can still run on an eligible postsubmit lane.
    pub fn check_postsubmit_capacity(&self, req: &Request) -> Result<()> {
        let machine = self.machine()?;
        if let Some(why) = self.speculative_budget_blocker(&machine)? {
            return Err(capability_refusal(&req.run, &why));
        }
        let cap = req.cap.strictest(req.checkout_cap);
        if cap.is_empty() {
            return Ok(());
        }
        let budget = self.limits.budget(&machine)?;
        let cap = cap.resolved(&budget);
        if let Some(threads) = cap.threads.filter(|&threads| threads < MIN_THREADS) {
            return Err(capability_refusal(
                &req.run,
                &format!(
                    "the configured postsubmit profile allows at most {threads} threads; {FLOOR}"
                ),
            ));
        }
        if let Some(memory) = cap.memory.filter(|&memory| memory < MIN_MEMORY) {
            return Err(capability_refusal(
                &req.run,
                &format!(
                    "the configured postsubmit profile allows at most {} of memory; {FLOOR}",
                    crate::bytes(memory)
                ),
            ));
        }
        Ok(())
    }

    fn speculative_blocker(&self) -> Result<Option<String>> {
        let machine = self.machine()?;
        if !machine.supports_speculation() {
            let threads = machine.threads;
            let memory = crate::bytes(machine.memory_total);
            return Ok(Some(format!(
                "the host has {threads} threads and {memory} of memory; {FLOOR}"
            )));
        }
        let threads = self.own_threads(&machine)?;
        if threads < MIN_THREADS {
            return Ok(Some(format!(
                "this process can use {threads} threads under its CPU affinity and cgroup quota; {FLOOR}"
            )));
        }
        for dir in self.bounds(None)? {
            if let Some(max) = machine::cgroup::memory_max(&dir)?.filter(|&max| max < MIN_MEMORY) {
                return Ok(Some(format!(
                    "{} limits memory to {}; {FLOOR}",
                    dir.join("memory.max").display(),
                    crate::bytes(max)
                )));
            }
        }
        if !self.scopes {
            return Ok(Some(
                "user systemd scopes are disabled for this queue".to_owned(),
            ));
        }
        Ok((!crate::scope::available()).then(|| {
            "the user systemd manager is unavailable (no private socket or systemd-run)".to_owned()
        }))
    }

    fn speculative_budget_blocker(&self, machine: &machine::Machine) -> Result<Option<String>> {
        let budget = match self.limits.budget(machine) {
            Ok(budget) => budget,
            Err(why) if why.code.id == code::NO_BUDGET.id => {
                return Ok(Some(format!("{}; {FLOOR}", why.cause)));
            }
            Err(why) => return Err(why),
        };
        let (threads, memory) =
            crate::schedule::most(&budget, machine, Class::Speculative, Cap::default());
        Ok((threads < MIN_THREADS || memory < MIN_MEMORY).then(|| {
            let memory = crate::bytes(memory);
            format!("the configured queue budget leaves {threads} threads and {memory} of memory for speculation; {FLOOR}")
        }))
    }

    /// Start foreground work before acquiring a checkout lock. A machine where the service was
    /// never initialized has no speculative interlock to open or create.
    pub fn enter_foreground_if_active(home_root: &Path) -> Result<Foreground> {
        let Some(store) =
            Store::existing_with_interlock(&Area::Queue.path(home_root), fence::NAME)?
        else {
            return Ok(Foreground { _lock: None });
        };
        enter(&store)
    }

    pub fn enter_foreground(&self) -> Result<Foreground> {
        enter(&self.store)
    }

    /// Sample whether it is worth preparing an optional run. Admission rechecks this state.
    pub fn speculative_idle(&self) -> Result<bool> {
        let store = self.store.clone().routed()?;
        let scan = store.scan()?;
        scan.require_complete()?;
        idle(&store, &scan)
    }

    /// Cancel an exact speculative ticket or grant, and prove its tree cannot still hold locks.
    pub fn stop_speculative(&self, registration: &Registration) -> Result<()> {
        let store = self.store.clone().routed()?;
        let until = Instant::now() + retire::LIMIT;
        let marked = retire::mark(&store, until, Some(registration))?;
        retire::wait_for_empty(&store, until, marked)
    }

    /// Serialize the final, already prepared publication with foreground arrival and cancellation.
    /// The closure should only install prepared records. Work that scans or hashes belongs before
    /// this call, so it cannot delay a foreground request.
    pub fn publish_speculative<T>(
        &self,
        registration: &Registration,
        commit: impl FnOnce() -> Result<T>,
    ) -> Result<Option<T>> {
        let store = self.store.clone().routed()?;
        let _admission = store.admission()?;
        let Some(_idle) = fence::idle(&store)? else {
            return Ok(None);
        };
        let scan = store.scan()?;
        scan.require_complete()?;
        if foreground_pending(&scan) || !can_publish(&store, &scan, registration)? {
            return Ok(None);
        }
        commit().map(Some)
    }

    pub(super) fn fence_request(
        &self,
        req: &Request,
        shared_parent: Option<&Registration>,
    ) -> Result<Foreground> {
        if self.parent.is_some() || shared_parent.is_some() {
            return Ok(Foreground { _lock: None });
        }
        if req.class != Class::Speculative {
            return enter(&self.store);
        }
        if fence::open(&self.store, false)?.is_none() {
            return Err(capability_refusal(
                &req.run,
                "the speculative foreground interlock is not enabled",
            ));
        }
        self.check_speculative_capacity(&req.run)?;
        Ok(Foreground { _lock: None })
    }
}

fn can_publish(store: &Store, scan: &Scan, registration: &Registration) -> Result<bool> {
    let mut current = registration;
    loop {
        let Some(ticket) = scan
            .leases
            .iter()
            .map(|live| &live.lease.ticket)
            .find(|ticket| {
                ticket.who.class == Class::Speculative && ticket.registration() == *current
            })
        else {
            return Ok(false);
        };
        if store.cancelled(current)? || store.registered_launch(current)?.stage != Stage::Running {
            return Ok(false);
        }
        let Some(parent) = &ticket.parent else {
            return Ok(true);
        };
        if parent.seq >= current.seq {
            return Ok(false);
        }
        current = parent;
    }
}

// Only active, ready or held foreground work is sufficient to block a speculative grant.
// Stalled tickets remain pending until the owner leaves the queue.
pub(super) fn foreground_pending(scan: &Scan) -> bool {
    !scan.retiring.is_empty()
        || scan
            .leases
            .iter()
            .any(|l| l.lease.ticket.who.class != Class::Speculative)
        || scan
            .tickets
            .iter()
            .chain(&scan.stalled)
            .any(|t| t.who.class != Class::Speculative)
}

pub(super) fn idle(store: &Store, scan: &Scan) -> Result<bool> {
    Ok(!foreground_pending(scan) && fence::idle(store)?.is_some())
}

/// Preserve durable records, but a cancelled launch that can no longer hold a process
/// should not delay the foreground planner while its coordinator drops the lease file.
pub(super) fn exclude_revoked(store: &Store, scan: &mut Scan) {
    scan.leases.retain(|live| {
        let ticket = &live.lease.ticket;
        ticket.who.class != Class::Speculative
            || !retire::revoked(store, &ticket.registration()).unwrap_or(false)
    });
}

fn enter(store: &Store) -> Result<Foreground> {
    let until = Instant::now() + retire::LIMIT;
    let Some(lock) = fence::shared(store, until)? else {
        return Ok(Foreground { _lock: None });
    };
    let store = store.clone().routed()?;
    let marked = retire::mark(&store, until, None)?;
    retire::wait_for_empty(&store, until, marked)?;
    Ok(Foreground { _lock: Some(lock) })
}

pub(super) fn refuse(run: &RunId, why: &str) -> Box<Diagnostic> {
    speculative_fault(&code::COMMAND_NOT_RUN, run, why)
}

fn capability_refusal(run: &RunId, why: &str) -> Box<Diagnostic> {
    speculative_fault(&code::SPECULATION_UNAVAILABLE, run, why)
}

fn speculative_fault(
    code: &'static fastgate_diag::Code,
    run: &RunId,
    why: &str,
) -> Box<Diagnostic> {
    Diagnostic::error(code, format!("speculative run {run}: {why}")).into()
}
