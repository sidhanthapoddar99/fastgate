//! Lend newly released CPU, and the memory it needs, without moving the original lease lock.
//! The memory is charged first, then the limit goes up, and only then may the run, or a command
//! inside it, use it.
//! Only a registered coordinator can publish a higher worker limit.

mod lend;
mod limit;
mod loan;
mod offer;

pub use lend::Use;
pub(super) use limit::Raises;

use super::Lease;
use crate::store::{Admission, LaunchRecord, Stage};
use fastgate_base::sync::lock;
use fastgate_base::widths::{Kind, Saw, Width};
use fastgate_diag::Result;
use fastgate_schedule::model;
use notify::event::{AccessKind, AccessMode, ModifyKind};
use notify::{Event, EventKind, RecommendedWatcher, Watcher};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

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
    /// The threads of the usual budget, which every growth but a loan stays within.
    usual: u32,
    /// What [`Self::borrows`] says.
    borrowed: AtomicBool,
    /// Whether more threads bring more memory of the run's own.
    more_memory: bool,
}

impl Lease {
    /// Subscribe before the first check, so a simultaneous release cannot be missed. Without
    /// `more_memory` the run takes threads only as far as the memory it has reaches.
    pub fn capacity_events(
        &self,
        limits: &model::Limits,
        more_memory: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let ceiling = match more_memory {
            true => self.width_ceiling(),
            false => self.width_limit(),
        };
        if ceiling <= self.threads() {
            return None;
        }
        let limits = limits.lending(limits.lends && self.may_borrow());
        let queue = crate::Queue::new(self.store.clone(), limits);
        let mut events = self.subscribe(queue, ceiling, wake)?;
        events.more_memory = more_memory;
        Some(events)
    }

    /// The most threads the run may get while it runs. Where its memory grows with them, only its ask
    /// limits them.
    pub fn width_ceiling(&self) -> u32 {
        match self.raises() {
            true => self.record.width_limit(u64::MAX),
            false => self.width_limit(),
        }
    }

    /// Whether the run may have threads of the reserve, on a machine that lends them.
    pub fn may_borrow(&self) -> bool {
        !self.record.ticket.ask.no_loan
    }

    /// Whether the run's memory may grow: its lease says so, and its limit is a slice's own.
    pub(crate) fn raises(&self) -> bool {
        let grows = |growth: model::Growth| growth.live.is_some();
        self.record.ticket.ask.grow.is_some_and(grows)
            && self
                .store
                .registered_launch(&self.registration())
                .is_ok_and(|record| record.raises())
    }

    /// The queue's lock, for a look that nobody needs any more once `runs` says that the work ended.
    fn admission_while(&self, runs: &dyn Fn() -> bool) -> Result<Admission> {
        let check = || match runs() {
            true => Ok(()),
            false => Err(crate::store::unknown(self.run(), "its work has ended")),
        };
        let end = Instant::now() + Duration::from_secs(10);
        self.store.admission_until_checked(end, &check)
    }

    /// What the launch record says of a run that has `width` threads now.
    fn expansion(&self, width: u32) -> Option<u32> {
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
        let lends = queue.limits.lends;
        let most = match lends {
            true => machine.threads,
            false => budget.threads,
        };
        let ceiling = ceiling.min(most);
        if ceiling <= self.threads() {
            return None;
        }
        self.watch(queue, (ceiling, budget.threads), lends, wake)
    }

    /// Hears of what the other runs take and free, and with `arrivals` of each new one too.
    fn watch(
        &self,
        queue: crate::Queue,
        (ceiling, usual): (u32, u32),
        arrivals: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Option<CapacityEvents> {
        let leases = self.store.dir("leases");
        let tickets = self.store.dir("tickets");
        let own = self.store.launch_path(self.run());
        let pending = Arc::new(AtomicBool::new(false));
        let sent = pending.clone();
        let handler = move |event: notify::Result<Event>| {
            if event.map_or(true, |event| changed(&event, &own, arrivals))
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
            usual,
            borrowed: AtomicBool::new(false),
            more_memory: true,
        })
    }
}

/// Ignore reads from the capacity check itself, ticket heartbeats and our own publication. A new
/// run matters only with `arrivals`: it may wait for what this one borrowed.
fn changed(event: &Event, own: &std::path::Path, arrivals: bool) -> bool {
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
            EventKind::Create(_) => path
                .extension()
                .is_some_and(|ext| ext == "run" || arrivals && ext == "json"),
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
        self.grow_while(lease, width, wanted, &|| true)
    }

    /// As [`CapacityEvents::grow`], but the wait for the lock ends as soon as `runs` says that the
    /// work has ended.
    pub fn grow_while(
        &self,
        lease: &Lease,
        width: u32,
        wanted: u32,
        runs: &dyn Fn() -> bool,
    ) -> u32 {
        self.grown(lease, width, wanted, runs).unwrap_or(width)
    }

    /// Existing waiters go first. Every check and the new width commit share one lock.
    fn grown(
        &self,
        lease: &Lease,
        width: u32,
        wanted: u32,
        runs: &dyn Fn() -> bool,
    ) -> Result<u32> {
        self.pending.store(false, Ordering::Release);
        let ceiling = wanted.min(self.ceiling);
        if width >= ceiling || self.registration != lease.registration() {
            return Ok(width);
        }
        let mut raises = lock(&lease.raises);
        self.ask_again(lease, *raises);
        let store = &lease.store;
        let admission = lease.admission_while(runs)?;
        let registration = lease.registration();
        let mut record = store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq)
            || record.stage != Stage::Running
            || record.remaining_threads.is_some()
        {
            return Ok(width);
        }
        self.settle(lease, &admission, &mut record, (width, &mut raises))?;
        let held = lease.runner_memory();
        let known = raises.awaited.is_none() && !raises.refused;
        let grows = self.more_memory && record.raises() && known;
        let offer = self.offer(store, &admission, (width, ceiling), (held, grows));
        let Some(offer) = offer.filter(|offer| offer.width > width) else {
            return Ok(width);
        };
        let (next, memory) = (offer.width, offer.memory);
        let awaited = (memory > held).then_some(memory).or(raises.awaited);
        let more = Raises { awaited, ..*raises };
        let charge = (Some(next), record.remaining_threads);
        record.set_width(charge, (lease.threads(), memory), Some(offer.saw));
        record.borrowed |= self.lends() && next > lease.threads();
        record.promised_memory = more.promise(held);
        store.write_launch(&admission, lease.run(), &record)?;
        *raises = more;
        admission
            .release()
            .map_err(|why| crate::store::unknown(lease.run(), &why.to_string()))?;
        if memory > held && !self.raised(lease, &record, (width, next), &mut raises) {
            return Ok(width);
        }
        Ok(next)
    }
}

impl LaunchRecord {
    /// Sets the threads that a run of `grant` threads is charged for beyond them, or those that are
    /// left of them, and notes when they changed, with the memory it has then and what the queue
    /// `saw` when it decided so.
    pub(super) fn set_width(
        &mut self,
        (expanded, remaining): (Option<u32>, Option<u32>),
        (grant, memory_bytes): (u32, u64),
        saw: Option<Saw>,
    ) {
        let had = (self.expanded_threads, self.remaining_threads);
        let before = self.charged_width(grant);
        if had != (expanded, remaining) {
            (self.expanded_threads, self.remaining_threads) = (expanded, remaining);
            let at_ms = crate::clock::boot_ms();
            self.width_since_ms = Some(at_ms);
            let threads = self.charged_width(grant);
            if threads != before {
                self.widths.push(Width {
                    kind: Kind::Changed,
                    at_ms,
                    threads,
                    memory_bytes,
                    queue_saw: saw,
                });
            }
        }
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

    /// The threads the ledger charges a run of `grant` for.
    pub(crate) fn charged_width(&self, grant: u32) -> u32 {
        let changed = self.remaining_threads.or(self.expanded_threads);
        changed.unwrap_or(grant)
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
