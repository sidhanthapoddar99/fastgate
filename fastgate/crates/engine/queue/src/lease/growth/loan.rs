//! Memory that a live run borrows beside its own, for as long as its work uses it.
//!
//! The queue counts a loan as a promise that never becomes the run's own. Every version charges a
//! promise, the kernel's limit may be that high, and no command inside the run counts on it.

use super::super::Lease;
use super::CapacityEvents;
use super::limit::{RAISED_WITHIN, Raises};
use crate::store::{Admission, LaunchRecord};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, Result};
use fastgate_schedule::{model, schedule};
use std::sync::atomic::Ordering;

impl Lease {
    /// The queue as a run sees it that borrows memory, or `None` when the memory of its lease cannot
    /// change.
    pub fn loans(&self, limits: &model::Limits) -> Option<CapacityEvents> {
        let queue = crate::Queue::new(self.store.clone(), *limits);
        let width = (self.threads(), self.threads());
        self.raises()
            .then(|| self.watch(queue, width, true, || {}))?
    }

    /// The cache has settled or declined placement. Return only its promise,
    /// leaving any case loans in place. Never lower a live kernel ceiling.
    pub fn end_build(&self) -> Result<()> {
        let mut raises = lock(&self.raises);
        if raises.build == 0 {
            return Ok(());
        }
        let admission = self.store.admission()?;
        let mut record = self.store.registered_launch(&self.registration())?;
        let next = Raises {
            build: 0,
            ..*raises
        };
        record.promised_memory = next
            .promise(self.runner_memory())
            .map(|n| n.saturating_add(self.external_memory()));
        self.store.write_launch(&admission, self.run(), &record)?;
        *raises = next;
        Ok(())
    }

    /// What this process borrowed for the run and has not given back.
    pub fn loan(&self) -> u64 {
        lock(&self.raises).loan
    }

    /// Takes back what a worker borrowed on this lease — promised memory and threads beyond the
    /// usual budget or confirmed memory — while keeping usual-budget growth for the steps that
    /// follow, unless a waiting run can start with what the gate grew by. The worker gives loans
    /// back itself where it can, but nobody can rely on one that was killed.
    pub fn end_loans(&self, queue: &crate::Queue) -> Result<()> {
        let admission = self.store.admission()?;
        let mut record = self.store.registered_launch(&self.registration())?;
        let promised = record.promised_memory.take();
        let grew = record.expanded_threads.is_some() || record.expanded_memory.is_some();
        if grew && self.waiter_can_start(queue, &admission) {
            let runner = self
                .record
                .grant
                .memory
                .saturating_sub(self.external_memory);
            self.runner_memory.store(runner, Ordering::Release);
            record.expanded_memory = None;
            let held = (self.granted_threads, self.record.grant.memory);
            record.set_width((None, record.remaining_threads), held, None);
            return self.store.write_launch(&admission, self.run(), &record);
        }
        let runner = self.sync_runner_memory(&record)?;
        let usual = queue.machine().map_or(self.granted_threads, |machine| {
            self.record.ticket.policy.budget(&machine).threads
        });
        let most = usual.min(self.record.recorded_limit(runner));
        let kept = record
            .expanded_threads
            .map(|width| width.min(most))
            .filter(|width| *width > self.granted_threads);
        let changed = kept != record.expanded_threads;
        if changed {
            let total = runner.saturating_add(self.external_memory);
            let held = (self.granted_threads, total);
            record.set_width((kept, record.remaining_threads), held, None);
        }
        if promised.is_some() || changed {
            self.store.write_launch(&admission, self.run(), &record)?;
        }
        Ok(())
    }

    /// Whether reverting this lease's live growth lets at least one more waiting run start now.
    fn waiter_can_start(&self, queue: &crate::Queue, admission: &Admission) -> bool {
        let Ok(mut scan) = self.store.scan() else {
            return false;
        };
        if !scan.damaged.is_empty() {
            return false;
        }
        if scan.returned_tickets().next().is_some() {
            return true;
        }
        if scan.tickets.is_empty() {
            return false;
        }
        let _ = self.store.reclaim(admission, &scan.dead);
        let Ok(machine) = queue.measured(admission, &mut scan) else {
            return false;
        };
        let mut tickets = scan.tickets.clone();
        tickets.iter_mut().for_each(|ticket| ticket.disk = None);
        self.store.sample_child_rooms(&mut scan, &tickets);
        let disk = crate::disk::ProbeSet::default();
        let admitted = |scan: &crate::store::Scan| {
            crate::admit::plan_observed(&queue.limits, &machine, scan, tickets.clone(), &disk)
                .map(|plan| {
                    plan.entries
                        .iter()
                        .filter(|(_, verdict)| matches!(verdict, schedule::Verdict::Granted { .. }))
                        .count()
                })
                .unwrap_or(0)
        };
        let before = admitted(&scan);
        let registration = self.registration();
        if let Some(own) = scan
            .leases
            .iter_mut()
            .find(|live| live.lease.ticket.registration() == registration)
        {
            own.lease.grant.threads = self.granted_threads;
            own.lease.grant.memory = self.record.grant.memory;
            own.promised = None;
        }
        admitted(&scan) > before
    }
}

impl CapacityEvents {
    /// Whether another run came or ended since the last look.
    pub fn changed(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    /// The loan of the run from now on, all of it charged, when its work could use `wanted` bytes. It
    /// becomes larger only for all that is wanted, and only while no run waits that could take that
    /// memory. What is not wanted goes back, and so does what another run needs, as soon as the work
    /// uses it no more. When the queue cannot be told, [`Lease::loan`] stays what it was, and the next
    /// look tries again.
    ///
    /// `settle` sets what the work may start on, and says how much of the loan it still uses, which can
    /// be more. It hears of less before the queue does, and of more once the queue counts it.
    pub fn lend<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        wanted: u64,
        runs: &dyn Fn() -> bool,
        mut settle: impl FnMut(u64) -> std::result::Result<u64, E>,
    ) -> std::result::Result<(), E> {
        let mut raises = lock(&lease.raises);
        let awaited = raises.awaited.unwrap_or(0);
        let with_build = wanted.saturating_add(raises.build);
        self.pending.store(false, Ordering::Release);
        let mut look = |admission: &Admission,
                        record: &mut LaunchRecord|
         -> std::result::Result<Option<LaunchRecord>, E> {
            let (own, had) = (lease.runner_memory(), raises.loan);
            // Nothing when the queue cannot be told, or while a run waits that needs the room.
            let offer = self.seen(&lease.store, admission).map_or(0, |seen| {
                let own = (&seen.own, seen.own.held);
                schedule::live_loan(&seen.machine, &seen.leases, own, &seen.bounds, with_build)
                    .saturating_sub(raises.build)
            });
            let more = wanted > had && offer >= wanted;
            if more && !record.allows(own.saturating_add(with_build)) {
                return Ok(Some(record.clone()));
            }
            let loan = if more {
                wanted
            } else {
                let left = offer.min(had);
                settle(left)?.clamp(left, had)
            };
            let next = Raises { loan, ..*raises };
            let ext = lease.external_memory();
            let promise = next.promise(own).map(|r| r.saturating_add(ext));
            if record.promised_memory != promise {
                record.promised_memory = promise;
                lease.store.write_launch(admission, lease.run(), record)?;
            }
            *raises = next;
            if more {
                settle(loan)?;
            }
            Ok(None)
        };
        let low = self.recorded(lease, runs, &mut look)?.flatten();
        // The limit goes up without the queue's lock, so what the queue lends is looked at again. A
        // smaller one than the run awaits would only end that question.
        let limit = lease
            .runner_memory()
            .saturating_add(with_build)
            .max(awaited);
        if let Some(record) = low
            && lease.raise(&record, limit, RAISED_WITHIN) == Ok(true)
        {
            self.recorded(lease, runs, &mut look)?;
        }
        Ok(())
    }
}

impl CapacityEvents {
    /// Fund cache growth before compiler startup without changing the CPU grant.
    /// The new pages are billed to this slice. A machine-wide offer alone cannot
    /// protect a compiler that would otherwise hit the slice's original ceiling.
    pub fn fund_build(&self, lease: &Lease, range: std::ops::RangeInclusive<u64>) -> u64 {
        let wanted = *range.end();
        let mut raises = lock(&lease.raises);
        if *raises != Raises::default() || range.is_empty() || wanted == 0 {
            return 0;
        }
        let held = lease.runner_memory();
        let reserve = |admission: &Admission, record: &mut LaunchRecord| -> Result<_> {
            if record.remaining_threads.is_some()
                || record.promised_memory.is_some()
                || record.runner_memory(lease.record())? != held
            {
                return Ok(None);
            }
            let Some(seen) = self.seen(&lease.store, admission) else {
                return Ok(None);
            };
            let extra = seen.build_room(wanted);
            if extra == 0 || !range.contains(&extra) {
                return Ok(None);
            }
            let next = held.saturating_add(extra);
            record.promised_memory = Some(next.saturating_add(lease.external_memory()));
            lease.store.write_launch(admission, lease.run(), record)?;
            raises.build = extra;
            Ok(Some((record.clone(), next)))
        };
        let Ok(Some(Some((record, next)))) = self.recorded(lease, &|| true, reserve) else {
            return 0;
        };
        if lease.raise(&record, next, RAISED_WITHIN) == Ok(true) && record.allows(next) {
            return raises.build;
        }
        drop(raises);
        let _ = lease.end_build();
        0
    }
}
