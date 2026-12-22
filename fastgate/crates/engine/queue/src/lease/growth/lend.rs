//! A run that is alone borrows the threads the reserve keeps free, and gives them back when
//! another run comes. Two numbers move apart then: the width up to which the run starts work goes
//! down at once, and what the ledger charges follows only as threads come free, so no other run
//! starts on threads that are still in use.

use super::super::Lease;
use super::CapacityEvents;
use crate::store::{Admission, LaunchRecord, Scan, Stage};
use fastgate_diag::Result;
use fastgate_schedule::model::{Machine, Ticket};
use fastgate_schedule::schedule::{self, Live};
use std::cmp::Ordering as Than;
use std::sync::atomic::Ordering;

/// The threads of a run, as its coordinator sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    /// Up to how many it starts work.
    pub width: u32,
    /// How many its work holds now, which can be more after the width went down.
    pub held: u32,
    /// How many it could use.
    pub wanted: u32,
}

impl CapacityEvents {
    /// Whether the run may borrow of the reserve, and so has to give back.
    pub fn lends(&self) -> bool {
        self.queue.limits.lends
    }

    /// The width of the run from now on: more while it is alone, its even part once others came.
    /// The ledger is charged for it, or for what is held while that is more.
    pub fn adjust(&self, lease: &Lease, now: Use) -> Result<u32> {
        self.pending.store(false, Ordering::Release);
        self.recorded(lease, |admission, record| {
            let next = self.fitting(lease, admission, now).unwrap_or(now.width);
            charge(lease, admission, record, next.max(now.held))?;
            Ok(next)
        })
        .map(|next| next.unwrap_or(now.width))
    }

    /// The run goes on at its grant, whatever it borrowed or gave away. Nothing of it may hold
    /// more any longer.
    pub fn back_to_grant(&self, lease: &Lease) -> Result<()> {
        self.borrowed.store(false, Ordering::Release);
        self.recorded(lease, |admission, record| {
            charge(lease, admission, record, lease.threads())
        })
        .map(drop)
    }

    /// Does `change` to the launch record under the admission lock, or nothing while the queue is
    /// out of reach or the run is not the one that runs.
    fn recorded<T>(
        &self,
        lease: &Lease,
        change: impl FnOnce(&Admission, &mut LaunchRecord) -> Result<T>,
    ) -> Result<Option<T>> {
        let registration = lease.registration();
        if self.registration != registration {
            return Ok(None);
        }
        let Ok(admission) = lease.store.admission() else {
            return Ok(None);
        };
        let mut record = lease.store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq) || record.stage != Stage::Running {
            return Ok(None);
        }
        change(&admission, &mut record).map(Some)
    }

    /// The width that suits the queue as it is, or `None` when it cannot be told.
    fn fitting(&self, lease: &Lease, admission: &Admission, now: Use) -> Option<u32> {
        let store = &lease.store;
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty() || scan.cancels.contains(&self.registration.run) {
            return None;
        }
        // The last CPU interval of a retired lease must not count as another program's work.
        store.reclaim(admission, &scan.dead).ok()?;
        let machine = self.queue.measured(admission, &mut scan, None).ok()?;
        let own = scan.registered(&self.registration)?.clone();
        let leases: Vec<Live> = scan.charged_leases().cloned().collect();
        let waiting = waiting(&scan, &leases);
        let ceiling = now.wanted.min(self.ceiling);
        let usual = own.lease.ticket.policy.budget(&machine).threads;
        if waiting.is_empty() && schedule::beside(&leases, &own).next().is_none() {
            let lent = schedule::lent_width(&machine, &leases, &own, ceiling);
            let width = lent.max(now.width.min(usual));
            self.borrowed
                .store(width.max(now.held) > usual, Ordering::Release);
            return Some(width);
        }
        if self.borrowed.load(Ordering::Acquire) {
            let part = |with: &[Ticket]| {
                let part = schedule::even_part(&machine, &leases, &own, ceiling, with);
                part.min(now.width)
            };
            let served =
                self.queue
                    .served_beside(&machine, &leases, (&own, part(&waiting)), &waiting);
            let width = part(&served);
            // It is down, and from here on it grows and waits as every other run does.
            let down = now.held <= width && waiting.is_empty();
            self.borrowed.store(!down, Ordering::Release);
            return Some(width);
        }
        let may_grow = waiting.is_empty()
            && own.charged_threads() == now.width
            && (own.remaining_threads.is_none() || started(&machine, &leases, &own));
        Some(match may_grow {
            true => regrown(&machine, &leases, own, ceiling).max(now.width),
            false => now.width,
        })
    }
}

/// Whether every other run had the time to take the threads it can use of those given back. Only
/// then is what is still free left over.
fn started(machine: &Machine, leases: &[Live], own: &Live) -> bool {
    let window = machine.cpu_window_ms.unwrap_or(0);
    schedule::beside(leases, own).all(|live| live.can_share_cpu(window))
}

/// The usual growth of a run that may have given threads back.
fn regrown(machine: &Machine, leases: &[Live], mut own: Live, ceiling: u32) -> u32 {
    own.lease.grant.threads = own.charged_threads();
    own.remaining_threads = None;
    schedule::live_width(machine, leases, &own, ceiling)
}

/// The runs that wait for a part of the machine. A claim of names alone, and a run inside another
/// run's grant, take none.
fn waiting(scan: &Scan, leases: &[Live]) -> Vec<Ticket> {
    let tickets = scan.tickets.iter().cloned().chain(scan.returned_tickets());
    tickets
        .filter(|ticket| !scan.cancels.contains(&ticket.run))
        .filter(|ticket| !ticket.ask.claims_only() && schedule::machine_charge(ticket, leases))
        .collect()
}

/// Charges the run for `threads`. Every reader of the record knows both fields: one for more than
/// the grant and one for less.
fn charge(
    lease: &Lease,
    admission: &Admission,
    record: &mut LaunchRecord,
    threads: u32,
) -> Result<()> {
    let (expanded, remaining) = match threads.cmp(&lease.threads()) {
        Than::Greater => (Some(threads), None),
        Than::Equal => (None, None),
        Than::Less => (None, Some(threads.max(1))),
    };
    if (record.expanded_threads, record.remaining_threads) == (expanded, remaining) {
        return Ok(());
    }
    (record.expanded_threads, record.remaining_threads) = (expanded, remaining);
    lease.store.write_launch(admission, lease.run(), record)
}

#[cfg(test)]
mod tests;
