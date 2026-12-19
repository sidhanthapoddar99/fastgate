//! Lend newly released CPU without moving the original lease lock or changing
//! the slice. Only a registered coordinator can publish a higher worker limit.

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
}

impl Lease {
    /// Subscribe before the first check, so a simultaneous release cannot be missed.
    pub fn capacity_events(
        &self,
        limits: &model::Limits,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let ceiling = self.record.width_limit(self.runner_memory);
        if ceiling <= self.threads() {
            return None;
        }
        let queue = crate::Queue::new(self.store.clone(), *limits);
        self.subscribe(queue, ceiling, wake)
    }

    fn subscribe(
        &self,
        queue: crate::Queue,
        ceiling: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let machine = queue.machine().ok()?;
        let budget = self.record.ticket.policy.budget(&machine);
        let ceiling = ceiling.min(budget.threads);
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
                path.parent() == own.parent() && path.extension().is_some_and(|ext| ext == "json")
            }
            EventKind::Create(_) => path.extension().is_some_and(|ext| ext == "run"),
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
        let admission = store.admission()?;
        let mut scan = store.scan()?;
        scan.require_complete()?;
        if !scan.tickets.is_empty()
            || scan.returned_tickets().next().is_some()
            || scan.cancels.contains(lease.run())
        {
            return Ok(width);
        }
        let registration = lease.registration();
        let mut record = store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq)
            || record.stage != Stage::Running
            || record.remaining_threads.is_some()
        {
            return Ok(width);
        }
        // As in initial admission, retire dead entries first. Their last CPU
        // interval would otherwise look like outside load after they exited.
        store.reclaim(&admission, &scan.dead)?;
        let machine = self.queue.measured(&admission, &mut scan, None)?;
        let Some(own) = scan.registered(&registration) else {
            return Ok(width);
        };
        if own.charged_threads() != width {
            return Ok(width);
        }
        let next = schedule::live_width(&machine, &scan.leases, own, ceiling);
        if next > width {
            record.expanded_threads = Some(next);
            store.write_launch(&admission, lease.run(), &record)?;
        }
        Ok(next)
    }
}

impl LaunchRecord {
    /// Both new workers and the queue use the same registered, memory-bounded ceiling.
    pub(crate) fn apply_width(&self, lease: &mut model::Lease) -> Result<()> {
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
            lease.grant.threads = width;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
