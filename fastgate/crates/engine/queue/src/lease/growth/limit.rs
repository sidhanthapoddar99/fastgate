//! How the memory of a live run goes up and comes back, and how the run and the queue hear of it.
//!
//! Two numbers do two jobs. The queue admits other runs against the promise in the run's record. The
//! kernel's limit only stops a run that runs away, so it goes up before anyone may use more and never
//! comes down: lowering it could kill a run that is well. A run that runs away after it gave a loan
//! back can take what it once borrowed on top of what it holds. The queue sees that, because it
//! charges a run for all it uses, and starts nothing without memory that is really free.

use super::CapacityEvents;
use crate::Lease;
use crate::machine::units::Pin;
use crate::scope::{Raising, Slice};
use crate::store::{Admission, LaunchRecord};
use fastgate_base::sync::lock;
use fastgate_diag::Result;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// systemd raises a limit in milliseconds. A run that does not get it in this time goes on without.
pub(super) const RAISED_WITHIN: Duration = Duration::from_secs(2);
/// A later look waits for this long at most, because a coordinator starts nothing meanwhile.
const ASKED_AGAIN: Duration = Duration::from_millis(100);

/// What a run asked for on top of the memory that is its own. The queue is always told what follows
/// from both, so whatever it could not be told is right again after the next look.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::lease) struct Raises {
    /// What the run has as its own once its limit is up and the queue knows it. It stays charged as
    /// long as systemd may still raise the limit.
    pub(super) awaited: Option<u64>,
    /// What it borrows beside its own.
    pub(super) loan: u64,
    /// Temporary room for compiler files, separate from what cases may borrow.
    pub(super) build: u64,
    /// systemd could not be asked for more memory of the run's own, so the run grows only as far as the
    /// memory it has reaches.
    pub(super) refused: bool,
}

impl Raises {
    /// What the queue charges the run for, when that is more than its `own` memory.
    pub(super) fn promise(self, own: u64) -> Option<u64> {
        let borrows = own.saturating_add(self.loan).saturating_add(self.build);
        Some(borrows.max(self.awaited.unwrap_or(0))).filter(|all| *all > own)
    }
}

impl CapacityEvents {
    /// Hears what came of a limit that did not go up in time, and asks for it once more where systemd
    /// refused it. [`Self::settle`] reads the limit itself.
    pub(super) fn ask_again(&self, lease: &Lease, raises: Raises) {
        if let Some(memory) = raises.awaited
            && let Ok(record) = lease.store.registered_launch(&lease.registration())
        {
            let _ = lease.raise(&record, memory, ASKED_AGAIN);
        }
    }

    /// Writes the `width` of the run and what it is charged for. A limit that went up makes the memory
    /// it was raised for the run's own: everyone may use it from now on.
    pub(super) fn settle(
        &self,
        lease: &Lease,
        admission: &Admission,
        record: &mut LaunchRecord,
        (width, raises): (u32, &mut Raises),
    ) -> Result<()> {
        let ext = lease.external_memory();
        let held = lease.runner_memory();
        let arrived = raises.awaited.filter(|memory| record.allows(*memory));
        let own = arrived.unwrap_or(held);
        let own_total = own.saturating_add(ext);
        let mut next = *raises;
        let mut now = record.clone();
        let charge = (lease.expansion(width), now.remaining_threads);
        now.set_width(charge, (lease.granted_threads(), own_total), None);
        if let Some(arrived) = arrived {
            next.awaited = None;
            // What the run gets of its own it owes no more.
            let added = own.saturating_sub(held);
            next.build = next.build.saturating_sub(added.saturating_sub(next.loan));
            next.loan = next.loan.saturating_sub(added);
            now.expanded_memory = Some(arrived.saturating_add(ext));
            // Only now may the run use the width that it was promised with this memory.
            now.width_since_ms = Some(crate::clock::boot_ms());
        }
        now.promised_memory = next.promise(own).map(|r| r.saturating_add(ext));
        if now != *record {
            lease.store.write_launch(admission, lease.run(), &now)?;
            *record = now;
        }
        lease.runner_memory.store(own, Ordering::Release);
        *raises = next;
        Ok(())
    }

    /// Raises the run's limit to the memory it awaits, so that the run and everyone in it may use it on
    /// its `next` width. `false` when the limit did not go up, or the queue could not be told: the run
    /// then keeps the `width` and the memory it has, and the next look finds out what became of it.
    pub(super) fn raised(
        &self,
        lease: &Lease,
        record: &LaunchRecord,
        (width, next): (u32, u32),
        raises: &mut Raises,
    ) -> bool {
        let up = match lease.raise(record, raises.awaited.unwrap_or(0), RAISED_WITHIN) {
            Ok(up) => up,
            Err(_) => {
                // Nobody asked systemd, so the limit cannot go up any more.
                (raises.awaited, raises.refused) = (None, true);
                false
            }
        };
        let width = if up { next } else { width };
        let told = lease.store.admission().and_then(|admission| {
            let mut record = lease.store.registered_launch(&lease.registration())?;
            self.settle(lease, &admission, &mut record, (width, raises))
        });
        up && told.is_ok() && raises.awaited.is_none()
    }
}

impl Lease {
    /// As [`LaunchRecord::raise`], with the one question that the run has open.
    pub(super) fn raise(
        &self,
        record: &LaunchRecord,
        memory: u64,
        within: Duration,
    ) -> std::result::Result<bool, String> {
        record.raise(memory, &mut lock(&self.raising), within)
    }
}

impl LaunchRecord {
    /// Whether the run has a slice of its own whose runner limit may be raised.
    pub(in crate::lease) fn raises(&self) -> bool {
        self.slice_dir.is_some()
    }

    /// The run's slice, once it is shown to be the one this record made, for as long as it is pinned.
    fn own_slice(&self) -> std::result::Result<(Slice, Pin), String> {
        let dir = self.slice_dir.as_deref().ok_or("the run has no slice")?;
        let pinned = self.slice_ownership.pin(dir)?;
        let slice = Slice::from_dir(dir).ok_or("the run's slice has another name")?;
        Ok((slice, pinned))
    }

    /// Lets the kernel give the run's units `memory`, and says whether it does after `within` at most.
    /// A limit that is that high already stays as it is. An error says that systemd was never asked.
    /// A question that systemd did not answer yet stays `open` for the next look.
    pub(super) fn raise(
        &self,
        memory: u64,
        open: &mut Raising,
        within: Duration,
    ) -> std::result::Result<bool, String> {
        let (slice, _pinned) = self.own_slice()?;
        if slice.allows(memory) {
            *open = Default::default();
            return Ok(true);
        }
        slice.raise_memory(memory, open, Instant::now() + within)
    }

    /// Whether the kernel gives the run's units `memory`.
    pub(super) fn allows(&self, memory: u64) -> bool {
        self.own_slice()
            .is_ok_and(|(slice, _pinned)| slice.allows(memory))
    }
}
