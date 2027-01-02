//! What a live run may take now, beside the runs that wait and the ones that hold a grant.

use super::CapacityEvents;
use crate::store::{Admission, Scan, Store};
use fastgate_base::widths::Saw;
use fastgate_schedule::model::{Machine, Ticket};
use fastgate_schedule::schedule::{self, Bound, Live, Reason, Spare, Verdict};
use std::collections::BTreeSet;

/// The queue as a live run sees it that may take more.
pub(super) struct Seen {
    pub(super) machine: Machine,
    /// Every lease, and what those take that start beside the run as soon as a slot comes free.
    pub(super) leases: Vec<Live>,
    pub(super) own: Live,
    pub(super) bounds: Vec<Bound>,
}

/// What a live run may have from now on.
#[derive(Debug, Clone, Copy)]
pub(super) struct Offer {
    pub(super) width: u32,
    pub(super) memory: u64,
    pub(super) saw: Saw,
    /// The room that the run lacks for no reason but fastgate's own count, when its width stays.
    pub(super) spare: Option<Spare>,
}

impl Seen {
    /// The same reserve, live floor and lease debits as the cache inventory.
    /// The existing lending rules also enforce project, checkout and ancestor limits.
    pub(super) fn build_room(&self, wanted: u64) -> u64 {
        let kept = self.leases.iter().filter_map(|l| l.lease.kept.as_ref());
        let budget = self
            .own
            .lease
            .ticket
            .policy
            .budget(&self.machine)
            .strictest(kept);
        let room = schedule::build_memory_room(&budget, &self.machine, &self.leases);
        let ask = room.min(wanted);
        let own = (&self.own, self.own.held);
        ask.min(schedule::live_loan(
            &self.machine,
            &self.leases,
            own,
            &self.bounds,
            ask,
        ))
    }

    fn saw(&self) -> Saw {
        let own = self.own.lease.ticket.registration();
        schedule::saw(&self.machine, &self.leases, Some(&own))
    }

    /// What the run may have on `width` threads and `memory`, of which it has `now`.
    fn offer(&self, (width, memory): (u32, u64), now: u32, full: Option<u32>) -> Offer {
        let (machine, leases, own) = (&self.machine, &self.leases, &self.own);
        let full = full.filter(|_| width <= now);
        Offer {
            width,
            memory,
            saw: self.saw(),
            spare: full.and_then(|used| schedule::spare(machine, leases, own, &self.bounds, used)),
        }
    }
}

impl CapacityEvents {
    /// Unavailable observations or a damaged peer can withhold an offer,
    /// but cannot invalidate the work already funded by this registration.
    /// `full` is how many threads its work uses, once that is all and more work waits.
    pub(super) fn offer(
        &self,
        store: &Store,
        admission: &Admission,
        (width, ceiling): (u32, u32),
        (held, external, raises): (u64, u64, bool),
        sampled: Option<fastgate_schedule::run_table::Demand>,
        full: Option<u32>,
    ) -> Option<Offer> {
        let seen = self.seen(store, admission)?;
        let (machine, leases, own) = (&seen.machine, &seen.leases, &seen.own);
        if own.charged_threads() != width {
            return None;
        }
        // A peer still filling its first grant gets its share before this
        // run takes the same threads again. Settled idle CPUs are available.
        let ceiling = if self.flexible && schedule::beside(leases, own).next().is_some() {
            ceiling.min(schedule::even_part(machine, leases, own, ceiling, &[]).max(width))
        } else {
            ceiling
        };
        let sampled = sampled.map(|mut next| {
            next.threads = own
                .lease
                .recorded_limit(held)
                .min(next.threads)
                .min(ceiling);
            next
        });
        if raises {
            let own = (own, own.held);
            let next = schedule::live_growth(
                machine,
                leases,
                own,
                &seen.bounds,
                ceiling,
                external,
                sampled,
            );
            return Some(seen.offer(next, width, full));
        }
        // Its slice allows what the runner holds: services may have a part of the grant, and a limit
        // that did not go up is charged all the same.
        let funded = sampled.map_or_else(|| own.lease.width_limit(held), |next| next.fits(held));
        let next = schedule::live_width(machine, leases, own, ceiling.min(funded));
        Some(seen.offer((next, held.saturating_add(external)), width, full))
    }

    /// The queue as it is, or `None` when it cannot be told or while a run waits for room that this one
    /// would take.
    pub(super) fn seen(&self, store: &Store, admission: &Admission) -> Option<Seen> {
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty()
            || scan.returned_tickets().next().is_some()
            || scan.cancels.contains(&self.registration.run)
        {
            return None;
        }
        // Discard the last CPU interval of a retired lease before measuring.
        store.reclaim(admission, &scan.dead).ok()?;
        let machine = self
            .queue
            .measured_after_window(admission, &mut scan)
            .ok()?;
        let next = self.goes_first(&machine, &mut scan)?;
        let ticket = scan.registered(&self.registration)?.lease.ticket.clone();
        let bounds = crate::admit::bounds_above(&ticket, &mut scan.leases);
        let own = scan.registered(&self.registration)?.clone();
        let aside = next
            .iter()
            .map(|ticket| schedule::expected(&machine, &scan.leases, ticket));
        Some(Seen {
            leases: scan.leases.iter().cloned().chain(aside).collect(),
            bounds,
            machine,
            own,
        })
    }

    /// The waiters that start as soon as what they wait for comes free, so this run leaves them the
    /// room to start in. `None` while one waits for room that this run would take.
    ///
    /// The runs that wait for one slot or build start one after another, so only the first of them
    /// counts. If all did, a queue at one slot would keep every running run narrow for as long as it
    /// lasts. A run that waits for the full share of another project gets nothing from this one. A
    /// run that holds a slot does not grow.
    pub(super) fn goes_first(&self, machine: &Machine, scan: &mut Scan) -> Option<Vec<Ticket>> {
        if scan.tickets.is_empty() {
            return Some(Vec::new());
        }
        let own = scan.registered(&self.registration)?.lease.ticket.clone();
        // Its disk is not looked at under the lock, so a run that waits for that goes first too.
        let mut tickets = scan.tickets.clone();
        tickets.iter_mut().for_each(|ticket| ticket.disk = None);
        self.queue.store.sample_child_rooms(scan, &tickets);
        let (limits, disk) = (&self.queue.limits, crate::disk::ProbeSet::default());
        let plan = crate::admit::plan_observed(limits, machine, scan, tickets, &disk).ok()?;
        let (mut slots, mut builders) = (BTreeSet::new(), BTreeSet::new());
        let mut next = Vec::new();
        for (run, verdict) in &plan.entries {
            let Verdict::Waits { reason, .. } = verdict else {
                return None;
            };
            let waiter = scan.tickets.iter().find(|ticket| ticket.run == *run)?;
            // One inside another run's grant starts in the room of that grant.
            let charged = schedule::machine_charge(waiter, &scan.leases);
            let first = match reason {
                Reason::Slot { name, .. } => charged && slots.insert(name),
                // Its build ends long before its run does, so that waiter needs room of its own.
                Reason::Builds { run } => charged && builders.insert(run),
                Reason::ShareThreads { .. } | Reason::ShareMemory { .. }
                    if waiter.who.project != own.who.project =>
                {
                    false
                }
                _ => return None,
            };
            if first {
                next.push(waiter.clone());
            }
        }
        Some(next)
    }
}
