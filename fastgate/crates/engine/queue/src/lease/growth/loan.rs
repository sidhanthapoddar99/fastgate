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

    /// What this process borrowed for the run and has not given back.
    pub fn loan(&self) -> u64 {
        lock(&self.raises).loan
    }

    /// Takes back what a worker borrowed on this lease, the memory and the threads beyond the grant,
    /// because the worker has ended and the lease goes on. The worker gives them back itself where it
    /// can, but nobody can rely on one that was killed.
    pub fn end_loans(&self) -> Result<()> {
        let admission = self.store.admission()?;
        let mut record = self.store.registered_launch(&self.registration())?;
        let loans = (record.promised_memory.take(), record.expanded_threads);
        let held = (self.threads(), self.runner_memory());
        record.set_width((None, record.remaining_threads), held, None);
        match loans {
            (None, None) => Ok(()),
            _ => self.store.write_launch(&admission, self.run(), &record),
        }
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
        self.pending.store(false, Ordering::Release);
        let mut look = |admission: &Admission,
                        record: &mut LaunchRecord|
         -> std::result::Result<Option<LaunchRecord>, E> {
            let (own, had) = (lease.runner_memory(), raises.loan);
            // Nothing when the queue cannot be told, or while a run waits that needs the room.
            let offer = self.seen(&lease.store, admission).map_or(0, |seen| {
                let own = (&seen.own, seen.own.held);
                schedule::live_loan(&seen.machine, &seen.leases, own, &seen.bounds, wanted)
            });
            let more = wanted > had && offer >= wanted;
            if more && !record.allows(own.saturating_add(wanted)) {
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
        let limit = lease.runner_memory().saturating_add(wanted).max(awaited);
        if let Some(record) = low
            && lease.raise(&record, limit, RAISED_WITHIN) == Ok(true)
        {
            self.recorded(lease, runs, &mut look)?;
        }
        Ok(())
    }
}
