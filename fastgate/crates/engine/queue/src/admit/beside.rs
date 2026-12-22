//! Which waiting runs would start if a running one had fewer threads.

use super::{Queue, plan};
use crate::disk::ProbeSet;
use crate::store::Scan;
use fastgate_schedule::model::{Machine, Ticket};
use fastgate_schedule::schedule::{self, Live, Verdict};

impl Queue {
    /// Those of `waiting` that would start once `own` holds only `threads`. One that waits for
    /// memory, a lock or a machine to itself gains nothing from them, nor does one that needs more
    /// threads than that leaves.
    pub(crate) fn served_beside(
        &self,
        machine: &Machine,
        leases: &[Live],
        (own, threads): (&Live, u32),
        waiting: &[Ticket],
    ) -> Vec<Ticket> {
        if waiting.is_empty() {
            return Vec::new();
        }
        // The measured CPU is that of the threads `own` still holds, so this plans by the ledger.
        let then = Machine {
            busy_threads: schedule::outside_threads(machine, own, leases).into(),
            cpu_window_ms: None,
            ..machine.clone()
        };
        let registration = own.lease.ticket.registration();
        let leases = leases.iter().cloned().map(|mut live| {
            live.cpu_threads = None;
            if live.lease.ticket.registration() == registration {
                live.lease.grant.threads = threads;
                live.remaining_threads = None;
            }
            live
        });
        let scan = Scan {
            leases: leases.collect(),
            ..Scan::default()
        };
        // A full disk holds every start back alike and is not read under this lock.
        let tickets = waiting.iter().cloned().map(|mut ticket| {
            ticket.disk = None;
            ticket
        });
        let disk = ProbeSet::observe([]);
        let plan = plan::plan_for(&self.limits, &then, &scan, tickets.collect(), None, &disk);
        let Ok(plan) = plan else {
            return Vec::new();
        };
        let starts =
            |ticket: &&Ticket| matches!(plan.verdict(&ticket.run), Some(Verdict::Granted { .. }));
        waiting.iter().filter(starts).cloned().collect()
    }
}
