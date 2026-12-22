//! Lend newly released CPU, and the memory it needs, without moving the original lease lock.
//! The memory is charged first, then the limit goes up, and only then may the run, or a command
//! inside it, use it.
//! Only a registered coordinator can publish a higher worker limit.

mod offer;

use super::Lease;
use crate::store::{LaunchRecord, Stage};
use fastgate_diag::Result;
use fastgate_schedule::model;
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

    /// What the launch record says of a run that has `width` threads now.
    fn borrowed(&self, width: u32) -> Option<u32> {
        (width > self.threads()).then_some(width)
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

    /// The width of the run after a look for more, at least the `width` it has. Replan only on a
    /// release event or the initial subscription. A queue that cannot be read or told now only
    /// keeps the run on that width.
    pub fn grow(&self, lease: &Lease, width: u32, wanted: u32) -> u32 {
        self.grown(lease, width, wanted).unwrap_or(width)
    }

    /// Existing waiters go first. Every check and the new width commit share one lock.
    fn grown(&self, lease: &Lease, width: u32, wanted: u32) -> Result<u32> {
        self.pending.store(false, Ordering::Release);
        let ceiling = wanted.min(self.ceiling);
        if width >= ceiling || self.registration != lease.registration() {
            return Ok(width);
        }
        let store = &lease.store;
        let admission = store.admission()?;
        let registration = lease.registration();
        let mut record = store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq)
            || record.stage != Stage::Running
            || record.remaining_threads.is_some()
        {
            return Ok(width);
        }
        if record.expanded_threads != lease.borrowed(width) {
            // The queue could not be told how the last look ended.
            record.expanded_threads = lease.borrowed(width);
            store.write_launch(&admission, lease.run(), &record)?;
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
        if memory > held && !self.raised(lease, (&record, memory), width) {
            return Ok(width);
        }
        Ok(next)
    }

    /// Raises the run's limit to the `memory` it was promised, and lets everyone use it once the
    /// kernel has it. `false` when it did not go up, or the queue could not be told: the run then
    /// keeps the `width` it had. The memory stays charged, because the limit is up or systemd may
    /// still raise it later, and nothing asks for more.
    fn raised(&self, lease: &Lease, (promised, memory): (&LaunchRecord, u64), width: u32) -> bool {
        let up = promised.raise(memory).is_ok();
        let told = self.tell(lease, up.then_some(memory), width).is_ok();
        self.stuck.store(!(up && told), Ordering::Release);
        if up && told {
            lease.runner_memory.store(memory, Ordering::Release);
        }
        up && told
    }

    /// Writes how the raise ended: the memory everyone may use from now on, or the `width` the run
    /// keeps without it.
    fn tell(&self, lease: &Lease, memory: Option<u64>, width: u32) -> Result<()> {
        let admission = lease.store.admission()?;
        let mut record = lease.store.registered_launch(&lease.registration())?;
        if memory.is_some() {
            record.expanded_memory = memory;
            // A higher limit that systemd was asked for before can still come.
            record.promised_memory = record.promised_memory.filter(|more| Some(*more) > memory);
        } else {
            record.expanded_threads = lease.borrowed(width);
        }
        lease.store.write_launch(&admission, lease.run(), &record)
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
