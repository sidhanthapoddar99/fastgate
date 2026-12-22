//! Lend newly released CPU without moving the original lease lock or changing
//! the slice. Only a registered coordinator can publish a higher worker limit.

mod lend;
pub use lend::Use;

use super::Lease;
use crate::store::{LaunchRecord, Stage};
use fastgate_diag::Result;
use fastgate_schedule::{model, schedule};
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, Watcher};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The subscription lives exactly as long as the coordinator can use another CPU.
pub struct CapacityEvents {
    _watch: RecommendedWatcher,
    pending: Arc<AtomicBool>,
    queue: crate::Queue,
    registration: model::Registration,
    ceiling: u32,
    /// Whether the run holds threads of the reserve, or has not come down from them yet.
    borrowed: AtomicBool,
}

impl Lease {
    /// Subscribe before the first check, so a simultaneous release cannot be missed.
    pub fn capacity_events(
        &self,
        limits: &model::Limits,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let ceiling = self.width_limit();
        if ceiling <= self.threads() {
            return None;
        }
        let limits = limits.lending(limits.lends && self.may_borrow());
        let queue = crate::Queue::new(self.store.clone(), limits);
        self.subscribe(queue, ceiling, wake)
    }

    /// Whether the run may have threads of the reserve, on a machine that lends them.
    pub fn may_borrow(&self) -> bool {
        !self.record.ticket.ask.no_loan
    }

    fn subscribe(
        &self,
        queue: crate::Queue,
        ceiling: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let machine = queue.machine().ok()?;
        let budget = self.record.ticket.policy.budget(&machine);
        let most = match queue.limits.lends {
            true => machine.threads,
            false => budget.threads,
        };
        let ceiling = ceiling.min(most);
        if ceiling <= self.threads() {
            return None;
        }
        let leases = self.store.dir("leases");
        let tickets = self.store.dir("tickets");
        let own = self.store.launch_path(self.run());
        let pending = Arc::new(AtomicBool::new(false));
        let sent = pending.clone();
        let handler = move |event: notify::Result<Event>| {
            if event.map_or(true, |event| changed(&event, &own))
                && !sent.swap(true, Ordering::AcqRel)
            {
                wake();
            }
        };
        let config = notify::Config::default().with_follow_symlinks(false);
        let mut watch = RecommendedWatcher::new(handler, config).ok()?;
        for dir in [leases, tickets] {
            watch.watch(&dir, crate::machine::ENTRY_WATCH).ok()?;
        }
        Some(CapacityEvents {
            _watch: watch,
            pending,
            queue,
            registration: self.registration(),
            ceiling,
            borrowed: AtomicBool::new(false),
        })
    }
}

/// Ignore reads from the capacity check itself, ticket heartbeats and our own publication.
fn changed(event: &Event, own: &std::path::Path) -> bool {
    if event.need_rescan() {
        return true;
    }
    event.paths.iter().any(|path| {
        if path == own {
            return false;
        }
        match event.kind {
            EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_)) => path
                .extension()
                .is_some_and(|ext| ext == "json" || ext == "run"),
            EventKind::Access(AccessKind::Close(AccessMode::Write)) => {
                path.extension().is_some_and(|ext| ext == "json")
            }
            EventKind::Modify(_) => {
                path.parent() == own.parent()
                    && path
                        .extension()
                        .is_some_and(|ext| ext == "json" || ext == "run")
            }
            // A new ticket is a run that may wait for threads this one borrowed.
            EventKind::Create(_) => path
                .extension()
                .is_some_and(|ext| ext == "run" || ext == "json"),
            _ => false,
        }
    })
}

impl CapacityEvents {
    pub fn ceiling(&self) -> u32 {
        self.ceiling
    }

    /// Replan only on a release event or the initial subscription. Existing
    /// waiters go first. Every check and the new width commit share one lock.
    pub fn grow(&self, lease: &Lease, width: u32, wanted: u32) -> Result<u32> {
        self.pending.store(false, Ordering::Release);
        let ceiling = wanted.min(self.ceiling);
        if width >= ceiling || self.registration != lease.registration() {
            return Ok(width);
        }
        let store = &lease.store;
        let Ok(admission) = store.admission() else {
            return Ok(width);
        };
        let registration = lease.registration();
        let mut record = store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq)
            || record.stage != Stage::Running
            || record.remaining_threads.is_some()
        {
            return Ok(width);
        }
        if record.effective_width(lease.record())? != width {
            return Ok(width);
        }
        let next = self
            .offer(store, &admission, width, ceiling)
            .unwrap_or(width);
        if next > width {
            record.expanded_threads = Some(next);
            record.borrowed |= next > lease.threads();
            store.write_launch(&admission, lease.run(), &record)?;
        }
        Ok(next)
    }

    /// Unavailable observations or a damaged peer can withhold an offer,
    /// but cannot invalidate the work already funded by this registration.
    fn offer(
        &self,
        store: &crate::Store,
        admission: &crate::store::Admission,
        width: u32,
        ceiling: u32,
    ) -> Option<u32> {
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty()
            || !scan.tickets.is_empty()
            || scan.returned_tickets().next().is_some()
            || scan.cancels.contains(&self.registration.run)
        {
            return None;
        }
        // Discard the last CPU interval of a retired lease before measuring.
        store.reclaim(admission, &scan.dead).ok()?;
        let machine = self.queue.measured(admission, &mut scan, None).ok()?;
        let own = scan.registered(&self.registration)?;
        (own.charged_threads() == width)
            .then(|| schedule::live_width(&machine, &scan.leases, own, ceiling))
    }
}

impl LaunchRecord {
    /// Both new workers and the queue use the same registered, memory-bounded ceiling.
    pub(crate) fn apply_width(&self, lease: &mut model::Lease) -> Result<()> {
        lease.grant.threads = self.effective_width(lease)?;
        Ok(())
    }

    /// The threads the ledger charges a run of `grant` for.
    pub(crate) fn charged_width(&self, grant: u32) -> u32 {
        let changed = self.remaining_threads.or(self.expanded_threads);
        changed.unwrap_or(grant)
    }

    fn effective_width(&self, lease: &model::Lease) -> Result<u32> {
        if let Some(width) = self.expanded_threads
            && self.registered == Some(lease.ticket.seq)
        {
            let limit = lease.width_limit(self.runner_memory(lease)?);
            if !(lease.grant.threads..=limit).contains(&width) {
                return Err(crate::store::unknown(
                    lease.run(),
                    "invalid expanded CPU width",
                ));
            }
            return Ok(width);
        }
        Ok(lease.grant.threads)
    }
}

#[cfg(test)]
mod tests;
