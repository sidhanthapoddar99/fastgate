//! Lend newly released CPU, and the memory it needs, without moving the original lease lock.
//! The memory is charged first, then the limit goes up, and only then may the run, or a command
//! inside it, use it.
//! Only a registered coordinator can publish a higher worker limit.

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
use std::time::{Duration, Instant};

/// systemd raises a limit in milliseconds. A run that does not get it in this time goes on without.
const RAISED_WITHIN: Duration = Duration::from_secs(2);

/// A run that could use more threads looks again after this long without an event. A program that
/// is no run ends or goes idle without a word to the queue, and what it leaves is free as well.
pub const LOOKS_AGAIN: Duration = Duration::from_secs(5);

/// The subscription lives exactly as long as the coordinator can use another CPU.
pub struct CapacityEvents {
    _watch: RecommendedWatcher,
    pending: Arc<AtomicBool>,
    queue: crate::Queue,
    registration: model::Registration,
    ceiling: u32,
    /// The slice's limit did not go up once, so nothing asks for more memory again.
    stuck: AtomicBool,
}

impl Lease {
    /// Subscribe before the first check, so a simultaneous release cannot be missed.
    pub fn capacity_events(
        &self,
        limits: &model::Limits,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let memory = match self.raises() {
            true => u64::MAX,
            false => self.runner_memory(),
        };
        let ceiling = self.record.width_limit(memory);
        if ceiling <= self.threads() {
            return None;
        }
        let queue = crate::Queue::new(self.store.clone(), *limits);
        self.subscribe(queue, ceiling, wake)
    }

    /// Whether the run's memory may grow: its lease says so, and its limit is a slice's own.
    fn raises(&self) -> bool {
        let grows = |growth: model::Growth| growth.live.is_some();
        self.record.ticket.ask.grow.is_some_and(grows)
            && self
                .store
                .registered_launch(&self.registration())
                .is_ok_and(|record| record.raises())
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
            stuck: AtomicBool::new(false),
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
        let held = lease.runner_memory();
        let raises = record.raises() && !self.stuck.load(Ordering::Acquire);
        let (next, memory) = self
            .offer(store, &admission, (width, ceiling), (held, raises))
            .unwrap_or((width, held));
        if next <= width {
            return Ok(width);
        }
        record.expanded_threads = Some(next);
        record.promised_memory = record
            .promised_memory
            .max((memory > held).then_some(memory));
        store.write_launch(&admission, lease.run(), &record)?;
        admission
            .release()
            .map_err(|why| crate::store::unknown(lease.run(), &why.to_string()))?;
        if memory > held && !self.raised(lease, (&record, memory), width)? {
            return Ok(width);
        }
        Ok(next)
    }

    /// Raises the run's limit to the `memory` it was promised, and lets everyone use it once the
    /// kernel has it. `false` when it did not go up: the run then keeps the `width` it had. The
    /// memory stays charged, because systemd may still raise the limit later, and nothing asks for
    /// more.
    fn raised(
        &self,
        lease: &Lease,
        (promised, memory): (&LaunchRecord, u64),
        width: u32,
    ) -> Result<bool> {
        let up = promised.raise(memory).is_ok();
        self.stuck.store(!up, Ordering::Release);
        let admission = lease.store.admission()?;
        let mut record = lease.store.registered_launch(&lease.registration())?;
        if up {
            (record.expanded_memory, record.promised_memory) = (Some(memory), None);
        } else {
            record.expanded_threads = (width > lease.threads()).then_some(width);
        }
        lease.store.write_launch(&admission, lease.run(), &record)?;
        if up {
            lease.runner_memory.store(memory, Ordering::Release);
        }
        Ok(up)
    }

    /// Unavailable observations or a damaged peer can withhold an offer,
    /// but cannot invalidate the work already funded by this registration.
    fn offer(
        &self,
        store: &crate::Store,
        admission: &crate::store::Admission,
        (width, ceiling): (u32, u32),
        (held, raises): (u64, bool),
    ) -> Option<(u32, u64)> {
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
        if own.charged_threads() != width {
            return None;
        }
        if raises {
            let bounds = crate::admit::bounds_above(&own.lease.ticket);
            return Some(schedule::live_growth(
                &machine,
                &scan.leases,
                own,
                &bounds,
                ceiling,
            ));
        }
        // Its slice allows what the runner holds: services may have a part of the grant, and a limit
        // that did not go up is charged all the same.
        let funded = own.lease.width_limit(held);
        let next = schedule::live_width(&machine, &scan.leases, own, ceiling.min(funded));
        Some((next, held))
    }
}

impl LaunchRecord {
    /// Whether the run has a slice of its own, with a limit for its runner alone.
    fn raises(&self) -> bool {
        self.slice_dir.is_some() && self.external_memory.is_none()
    }

    /// Raises the limits of the run's units, once its slice is shown to be the one this record made.
    fn raise(&self, memory: u64) -> std::result::Result<(), String> {
        let dir = self.slice_dir.as_deref().ok_or("the run has no slice")?;
        let _pinned = self.slice_ownership.pin(dir)?;
        crate::scope::Slice::from_dir(dir)
            .ok_or("the run's slice has another name")?
            .raise_memory(memory, Instant::now() + RAISED_WITHIN)
    }

    /// Both new workers and the queue use the same registered, memory-bounded ceiling.
    pub(crate) fn apply_width(&self, lease: &mut model::Lease) -> Result<()> {
        let (threads, memory) = (self.effective_width(lease)?, self.expanded_memory);
        if self.promised_memory.is_some() {
            self.charged_memory(lease)?;
        }
        if memory.is_some() {
            // The whole grant of a run that grew is its runner's.
            lease.grant.memory = self.runner_memory(lease)?;
        }
        lease.grant.threads = threads;
        Ok(())
    }

    fn effective_width(&self, lease: &model::Lease) -> Result<u32> {
        if let Some(width) = self.expanded_threads
            && self.registered == Some(lease.ticket.seq)
        {
            let limit = lease.width_limit(self.charged_memory(lease)?);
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
