//! What a live run may take now, beside the runs that wait and the ones that hold a grant.

use super::CapacityEvents;
use crate::store::{Admission, Scan, Store};
use fastgate_base::RunId;
use fastgate_schedule::model::Machine;
use fastgate_schedule::schedule::{self, Reason, Verdict};

impl CapacityEvents {
    /// Unavailable observations or a damaged peer can withhold an offer,
    /// but cannot invalidate the work already funded by this registration.
    pub(super) fn offer(
        &self,
        store: &Store,
        admission: &Admission,
        (width, ceiling): (u32, u32),
        (held, raises): (u64, bool),
    ) -> Option<(u32, u64)> {
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty()
            || scan.returned_tickets().next().is_some()
            || scan.cancels.contains(&self.registration.run)
        {
            return None;
        }
        // Discard the last CPU interval of a retired lease before measuring.
        store.reclaim(admission, &scan.dead).ok()?;
        let slice = scan.registered(&self.registration)?.slice.clone();
        let taken = || slice.as_deref().and_then(crate::machine::cgroup::taken);
        let before = taken().unwrap_or(0);
        let machine = self.queue.measured(admission, &mut scan, None).ok()?;
        self.goes_first(&machine, &mut scan)?;
        let own = scan.registered(&self.registration)?;
        if own.charged_threads() != width {
            return None;
        }
        if raises {
            let bounds = crate::admit::bounds_above(&own.lease.ticket);
            // The run goes on while the machine is read, so what it held both times is its own.
            let used = taken().unwrap_or(0).min(before);
            return Some(schedule::live_growth(
                &machine,
                &scan.leases,
                (own, used),
                &bounds,
                ceiling,
            ));
        }
        // Its slice allows what the runner holds: services may have a part of the grant, and a limit
        // that did not go up is charged all the same.
        let funded = own.lease.width_limit(held);
        let next = schedule::live_width(&machine, &scan.leases, own, ceiling.min(funded));
        Some((next, held))
    }

    /// `None` while a run waits that could start on what this one would take. One that waits for a
    /// slot, a lock or the full share of another project gains nothing when this one takes nothing.
    fn goes_first(&self, machine: &Machine, scan: &mut Scan) -> Option<()> {
        if scan.tickets.is_empty() {
            return Some(());
        }
        let own = &scan.registered(&self.registration)?.lease.ticket;
        let project = own.who.project.clone();
        // Its disk is not looked at under the lock, so a run that waits for that goes first too.
        let mut tickets = scan.tickets.clone();
        tickets.iter_mut().for_each(|ticket| ticket.disk = None);
        self.queue.store.sample_child_rooms(scan, &tickets);
        let (limits, disk) = (&self.queue.limits, crate::disk::ProbeSet::default());
        let plan = crate::admit::plan_observed(limits, machine, scan, tickets, &disk).ok()?;
        let shares = |run: &RunId| {
            let waiter = scan.tickets.iter().find(|ticket| ticket.run == *run);
            waiter.is_none_or(|ticket| ticket.who.project == project)
        };
        let elsewhere = |(run, verdict): &(RunId, Verdict)| match verdict {
            Verdict::Granted { .. } => false,
            Verdict::Waits { reason, .. } => match reason {
                Reason::Slot { .. } | Reason::Lock { .. } | Reason::BehindLock { .. } => true,
                Reason::ShareThreads { .. } | Reason::ShareMemory { .. } => !shares(run),
                _ => false,
            },
        };
        plan.entries.iter().all(elsewhere).then_some(())
    }
}
