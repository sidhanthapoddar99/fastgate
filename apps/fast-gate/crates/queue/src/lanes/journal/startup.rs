use super::LaneJournal;
use super::liveness::ScopePin;
use crate::bounded_io::MonotonicDeadline;
use crate::lanes::Generation;
use crate::model::Registration;
use crate::scope::{Slice, SliceOwnership};
use rustix::io::Errno;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

/// Probe the scope on the caller's bounded read path, then persist its verified identity on a
/// worker. A timed-out write can complete later, but cannot send launch authorization.
pub(in crate::lanes) fn enroll_scope(
    journal: Arc<Mutex<LaneJournal>>,
    generation: Generation,
    registration: Registration,
    slice: &Slice,
    ownership: &SliceOwnership,
    cutoff: MonotonicDeadline,
) -> io::Result<()> {
    let pin = ScopePin::capture(registration, slice, ownership)?;
    persist_scope(journal, generation, pin, cutoff)
}

pub(super) fn persist_scope(
    journal: Arc<Mutex<LaneJournal>>,
    generation: Generation,
    pin: ScopePin,
    cutoff: MonotonicDeadline,
) -> io::Result<()> {
    #[cfg(test)]
    let stall = crate::bounded_io::stalls::take(crate::bounded_io::stalls::Point::ScopeFlush);
    crate::bounded_io::write_before(cutoff, move || {
        let mut journal = try_lock(&journal)?;
        let owner = journal
            .active()
            .filter(|owner| generation.matches_journal(owner))
            .cloned()
            .ok_or(Errno::STALE)?;
        #[cfg(test)]
        crate::bounded_io::stalls::hold(stall);
        journal.pin_scope(&owner, pin)
    })
}

/// An unfinished write retains the journal and its controller lock. Other lane operations must
/// refuse while it is outstanding instead of waiting on the mutex.
pub(in crate::lanes) fn try_lock(
    journal: &Mutex<LaneJournal>,
) -> io::Result<MutexGuard<'_, LaneJournal>> {
    journal.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => Errno::BUSY.into(),
        TryLockError::Poisoned(_) => Errno::IO.into(),
    })
}
