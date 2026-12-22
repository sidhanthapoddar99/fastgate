//! How the memory limit of a live run goes up, and how the run and the queue hear of it.

use super::CapacityEvents;
use crate::Lease;
use crate::machine::units::Pin;
use crate::scope::Slice;
use crate::store::{Admission, LaunchRecord};
use fastgate_base::sync::lock;
use fastgate_diag::Result;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// systemd raises a limit in milliseconds. A run that does not get it in this time goes on without.
const RAISED_WITHIN: Duration = Duration::from_secs(2);
/// A later look asks again for this long at most, because a coordinator starts nothing meanwhile.
const ASKED_AGAIN: Duration = Duration::from_millis(100);

/// How the run's memory limit stands after the last time the run asked for more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Limit {
    /// The queue knows it, so the run may ask for more.
    Known,
    /// The run keeps the memory it has and never asks.
    Fixed,
    /// systemd was asked, and nobody has seen the limit go up, or the queue could not be told that it
    /// did. The promise stays charged, because the limit is up or systemd may still raise it.
    Awaited,
    /// systemd could not be asked, so the run goes on with the memory it has.
    Unreachable,
}

impl CapacityEvents {
    /// Asks once more for a limit that did not go up in time. systemd need not act on a request whose
    /// sender gave up before it was read, so nothing else may raise that limit. The memory is charged
    /// already, and [`Self::settle`] reads what came of it.
    pub(super) fn ask_again(&self, lease: &Lease) {
        if *lock(&self.limit) != Limit::Awaited {
            return;
        }
        if let Ok(record) = lease.store.registered_launch(&lease.registration())
            && let Some(memory) = record.promised_memory
            && !record.is_limited_to(memory)
        {
            let _ = record.raise(memory, ASKED_AGAIN);
        }
    }

    /// Writes what the queue has not heard of the last look: the `width` it left the run on, a limit
    /// that went up only since then, which everyone may use from now on, and a promise that systemd
    /// was never told of, which nothing can raise.
    pub(super) fn settle(
        &self,
        lease: &Lease,
        admission: &Admission,
        record: &mut LaunchRecord,
        width: u32,
    ) -> Result<()> {
        let mut limit = lock(&self.limit);
        let awaited = record.promised_memory.filter(|_| *limit == Limit::Awaited);
        let arrived = awaited.filter(|memory| record.is_limited_to(*memory));
        let mut now = record.clone();
        now.expanded_threads = lease.expansion(width);
        if let Some(memory) = arrived {
            now.confirm(memory);
        } else if *limit == Limit::Unreachable {
            now.promised_memory = None;
        }
        if now != *record {
            lease.store.write_launch(admission, lease.run(), &now)?;
            *record = now;
        }
        if let Some(memory) = arrived {
            lease.runner_memory.store(memory, Ordering::Release);
            *limit = Limit::Known;
        }
        Ok(())
    }

    /// Raises the run's limit to the `memory` it was promised, and lets everyone use it once the
    /// kernel has it. `false` when it did not go up, or the queue could not be told: the run then
    /// keeps the `width` it had, and the next look finds out what became of the limit.
    pub(super) fn raised(
        &self,
        lease: &Lease,
        (promised, memory): (&LaunchRecord, u64),
        width: u32,
    ) -> bool {
        let raised = promised.raise(memory, RAISED_WITHIN);
        let up = raised == Ok(true);
        let told = self.tell(lease, up.then_some(memory), width).is_ok();
        *lock(&self.limit) = match raised {
            Ok(true) if told => Limit::Known,
            Ok(_) => Limit::Awaited,
            Err(_) => Limit::Unreachable,
        };
        if up && told {
            lease.runner_memory.store(memory, Ordering::Release);
        }
        up && told
    }

    /// Writes how the raise ended: the memory everyone may use from now on, or the `width` the run
    /// keeps without it.
    pub(super) fn tell(&self, lease: &Lease, memory: Option<u64>, width: u32) -> Result<()> {
        let admission = lease.store.admission()?;
        let mut record = lease.store.registered_launch(&lease.registration())?;
        match memory {
            Some(memory) => record.confirm(memory),
            None => record.expanded_threads = lease.expansion(width),
        }
        lease.store.write_launch(&admission, lease.run(), &record)
    }
}

impl LaunchRecord {
    /// Whether the run has a slice of its own, with a limit for its runner alone.
    pub(super) fn raises(&self) -> bool {
        self.slice_dir.is_some() && self.external_memory.is_none()
    }

    /// Lets everyone use `memory` from now on. A higher limit that systemd was asked for before can
    /// still come, so it stays charged.
    fn confirm(&mut self, memory: u64) {
        self.expanded_memory = Some(memory);
        self.promised_memory = self.promised_memory.filter(|more| *more > memory);
    }

    /// The run's slice, once it is shown to be the one this record made, for as long as it is pinned.
    fn own_slice(&self) -> std::result::Result<(Slice, Pin), String> {
        let dir = self.slice_dir.as_deref().ok_or("the run has no slice")?;
        let pinned = self.slice_ownership.pin(dir)?;
        let slice = Slice::from_dir(dir).ok_or("the run's slice has another name")?;
        Ok((slice, pinned))
    }

    /// Raises the limits of the run's units, and says whether they are up after `within` at most. An
    /// error says that systemd was never asked.
    pub(super) fn raise(&self, memory: u64, within: Duration) -> std::result::Result<bool, String> {
        let (slice, _pinned) = self.own_slice()?;
        slice.raise_memory(memory, Instant::now() + within)
    }

    /// Whether the kernel holds the run's units to `memory`.
    fn is_limited_to(&self, memory: u64) -> bool {
        self.own_slice()
            .is_ok_and(|(slice, _pinned)| slice.is_limited_to(memory))
    }
}
