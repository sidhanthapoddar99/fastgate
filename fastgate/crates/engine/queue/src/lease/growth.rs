//! Lend newly released CPU, and the memory it needs, without moving the original lease lock.
//! The memory is charged first, then the limit goes up, and only then may the run, or a command
//! inside it, use it.
//! Only a registered coordinator can publish a higher worker limit.

mod few;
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
    follows_home: bool,
    flexible: bool,
    contended: AtomicBool,
    total_threads: u32,
    /// What [`Self::borrows`] says.
    borrowed: AtomicBool,
    /// Whether more threads bring more memory of the run's own.
    more_memory: bool,
    /// Whether a check of the run is ready that only a thread keeps from its start.
    checks_wait: AtomicBool,
    /// Whether the last look found that only fastgate's own count keeps the run on few threads.
    kept_on_few: AtomicBool,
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
        if ceiling <= self.threads() && !self.follows_home() && !self.flexible() {
            return None;
        }
        let limits = limits.lending(limits.lends && self.may_borrow());
        let queue = crate::Queue::new(self.store.clone(), limits);
        let mut events = self.subscribe(queue, ceiling, wake)?;
        events.more_memory = more_memory;
        Some(events)
    }

    fn flexible(&self) -> bool {
        let t = &self.record.ticket;
        t.parent.is_none()
            && !t.explicit_share()
            && !t.ask.alone
            && t.ask.slots.is_empty()
            && t.ask.threads_min < t.ask.threads_max
    }

    fn follows_home(&self) -> bool {
        self.store.reserve_path().is_some()
            && self.record.ticket.policy.shared.is_none()
            && self.record.ticket.parent.is_none()
            && self.record.ticket.ask.threads_max > 1
    }

    /// The most threads the run may get while it runs. Where its memory grows with them, only its ask
    /// limits them.
    pub fn width_ceiling(&self) -> u32 {
        match self.raises() {
            true => self.record.width_limit(u64::MAX),
            false => self.record.recorded_limit(self.runner_memory()),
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

    /// Share one reading for the original cap and the cases that fit on it.
    pub(crate) fn measured_room(&self) -> (Option<u64>, Option<u32>) {
        let Ok(record) = self.store.registered_launch(&self.registration()) else {
            return (None, None);
        };
        let grows = self
            .record
            .ticket
            .ask
            .grow
            .is_some_and(|g| g.live.is_some());
        let cap = (grows && record.raises()).then(|| self.own_memory(Some(&record)));
        let cases = record.cases.filter(|_| {
            record.slice_dir.is_some()
                && !record.borrowed
                && !record.gave_way
                && record.promised_memory.is_none()
        });
        (cap, cases)
    }

    /// Mark the command before its payload is started. A nested command
    /// cannot change the account of its parent.
    pub fn note_exec_width(&self, follows: bool) -> Result<()> {
        let admission = self.store.admission()?;
        let registration = self.registration();
        let mut record = self.store.registered_launch(&registration)?;
        record.sharing.follows_jobs = Some(follows);
        self.store.write_launch(&admission, self.run(), &record)
    }

    /// Hand the worker's actual concurrency to the supervisor. Only a whole
    /// successful result there can teach the next selection.
    pub fn note_cases(&self, cases: u32) -> Result<()> {
        let admission = self.store.try_admission()?;
        let registration = self.registration();
        let mut record = self.store.registered_launch(&registration)?;
        if record.registered == Some(registration.seq) && record.stage == Stage::Running {
            record.cases = Some(cases);
            self.store.write_launch(&admission, self.run(), &record)?;
        }
        Ok(())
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
        (width > self.granted_threads()).then_some(width)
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
        let most = match lends || self.follows_home() {
            true => machine.threads,
            false => budget.threads,
        };
        let ceiling = ceiling.min(most);
        if ceiling <= self.threads() && !self.follows_home() && !self.flexible() {
            return None;
        }
        self.watch(
            queue,
            (ceiling, budget.threads),
            lends || self.flexible(),
            wake,
        )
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
        let settings = self.store.reserve_path().map(std::path::Path::to_owned);
        let handler = move |event: notify::Result<Event>| {
            if event.map_or(true, |event| {
                settings.as_ref().is_some_and(|file| {
                    event.paths.contains(file) && !matches!(event.kind, EventKind::Access(_))
                }) || changed(&event, &own, arrivals)
            }) && !sent.swap(true, Ordering::AcqRel)
            {
                wake();
            }
        };
        let config = notify::Config::default().with_follow_symlinks(false);
        let mut watch = RecommendedWatcher::new(handler, config).ok()?;
        for dir in [leases, tickets] {
            watch.watch(&dir, crate::machine::ENTRY_WATCH).ok()?;
        }
        if let Some(home) = self.store.reserve_path().and_then(std::path::Path::parent) {
            // The ordinary capacity checks still pick up edits if a watch is unavailable.
            let _ = watch.watch(home, notify::RecursiveMode::NonRecursive);
        }
        let total_threads = self.record.ticket.policy.kept.threads.saturating_add(usual);
        Some(CapacityEvents {
            _watch: watch,
            pending,
            queue,
            registration: self.registration(),
            ceiling,
            usual,
            follows_home: self.follows_home(),
            flexible: self.flexible(),
            contended: AtomicBool::new(false),
            total_threads,
            borrowed: AtomicBool::new(false),
            more_memory: true,
            checks_wait: AtomicBool::new(false),
            kept_on_few: AtomicBool::new(false),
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

    /// A sleeping peer can wake without changing its record. While sharing,
    /// look at each new full CPU window. Alone keep the ordinary idle retry.
    pub fn recheck_after(&self) -> Duration {
        if self.contended.load(Ordering::Acquire) {
            Duration::from_secs(1)
        } else {
            LOOKS_AGAIN
        }
    }

    /// The threads of the usual budget, which every growth but a loan stays within.
    pub fn usual(&self) -> u32 {
        if self.follows_home
            && let Ok(Some(limits)) = self.queue.store.current_limits()
        {
            let limits = crate::probe::Named::read().limits(limits);
            let reserved = model::reserved_threads(limits.reserve_cpu, self.total_threads.into());
            return self.total_threads.saturating_sub(reserved as u32).max(1);
        }
        self.usual
    }

    /// A new home setting may give back threads even after the run reached its ceiling.
    pub fn watches_width(&self) -> bool {
        self.follows_home || self.lends() || self.flexible
    }

    /// The width of the run within the usual budget, at least the one it has now, with the memory for
    /// it. Existing waiters go first. Every check and the new width commit share one lock.
    fn within_usual(
        &self,
        lease: &Lease,
        Use { width, wanted }: Use,
        runs: &dyn Fn() -> bool,
        work: lend::Work<'_>,
    ) -> Result<u32> {
        self.pending.store(false, Ordering::Release);
        let few_before = self.kept_on_few.swap(false, Ordering::AcqRel);
        let ceiling = wanted.min(self.ceiling);
        let plan = lease.record.ticket.ask.grow;
        let samples = plan.is_some_and(|g| g.start_cost > 0);
        let blocked = |need: fastgate_schedule::run_table::Demand| {
            need.active > 0 && need.short(ceiling, lease.runner_memory())
        };
        if width >= ceiling {
            let lend::Work::Tests(table) = &work else {
                return Ok(width);
            };
            if !samples || !self.more_memory || plan.is_none_or(|g| g.live.is_none()) {
                return Ok(width);
            }
            // Most full runs need no admission lock. Only a blocked wave
            // warrants a look, and its reading is rechecked under the lock.
            let (need, _) = table.demand(true, false);
            if !need.is_some_and(blocked) {
                return Ok(width);
            }
        }
        if self.registration != lease.registration() {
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
            || width >= ceiling && record.charged_width(lease.granted_threads()) != width
        {
            return Ok(width);
        }
        self.settle(lease, &admission, &mut record, (width, &mut raises))?;
        let ext = lease.external_memory();
        let held = lease.runner_memory();
        let known = raises.awaited.is_none() && !raises.refused;
        let grows = self.more_memory && record.raises() && known;
        let (sampled, full) = match work {
            lend::Work::Tests(table) => {
                let waits = self.checks_wait.load(Ordering::Acquire);
                table.demand(samples, waits)
            }
            lend::Work::Checks(funded) => (samples.then_some(funded), None),
            lend::Work::Fixed => (None, None),
        };
        let memory_only = grows && sampled.is_some_and(blocked);
        if width >= ceiling && !memory_only {
            return Ok(width);
        }
        let offer = self.offer(
            store,
            &admission,
            (width, ceiling),
            (held, ext, grows),
            sampled,
            full,
        );
        let spare = offer.and_then(|offer| offer.spare);
        let Some(offer) = offer.filter(|offer| {
            offer.width > width || memory_only && offer.memory.saturating_sub(ext) > held
        }) else {
            let found = spare.map(|spare| (spare, width));
            self.note_spare((lease, &admission), &mut record, found, few_before)?;
            return Ok(width);
        };
        let (next, total) = (offer.width, offer.memory);
        let runner = total.saturating_sub(ext);
        let awaited = (runner > held).then_some(runner).or(raises.awaited);
        let more = Raises { awaited, ..*raises };
        let charge = (lease.expansion(next), record.remaining_threads);
        record.set_width(charge, (lease.granted_threads(), total), Some(offer.saw));
        record.borrowed |= self.lends() && next > lease.granted_threads();
        record.promised_memory = more.promise(held).map(|r| r.saturating_add(ext));
        store.write_launch(&admission, lease.run(), &record)?;
        *raises = more;
        admission
            .release()
            .map_err(|why| crate::store::unknown(lease.run(), &why.to_string()))?;
        if runner > held && !self.raised(lease, &record, (width, next), &mut raises) {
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
                    runner_memory_bytes: None,
                    service_memory_bytes: None,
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
            // Keep service memory split off while charging the full grown grant.
            lease.grant.memory = self.total_memory(lease)?;
        }
        lease.grant.threads = threads;
        Ok(())
    }

    /// The threads the ledger charges a run of `grant` for.
    pub(crate) fn charged_width(&self, grant: u32) -> u32 {
        let changed = self.remaining_threads.or(self.expanded_threads);
        changed.unwrap_or(grant)
    }

    pub(super) fn effective_width(&self, lease: &model::Lease) -> Result<u32> {
        if let Some(width) = self.expanded_threads
            && self.registered == Some(lease.ticket.seq)
        {
            let limit = lease.recorded_limit(self.charged_memory(lease)?);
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
