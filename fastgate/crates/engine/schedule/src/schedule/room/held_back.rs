//! How many threads a live run may ever have, and what keeps it from more than it has now, by the
//! rules that admission and growth follow.

use super::{Room, beside, live_growth, live_width};
use crate::model::{Ask, Machine, Start};
use crate::schedule::{Live, Reason, machine_charge};
use fastgate_base::allowance::HeldBack;

/// What a live run may still get.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reach {
    /// The most threads it could have if nothing else ran. A run that borrows the reserve can have
    /// more than that, and then it is what it has.
    pub most: u32,
    /// Why it has no more now. `None` when nobody knows, and when it has all there are.
    pub held_back_by: Option<HeldBack>,
}

/// What `own` may still get beside the other `leases`. `gave_way`: it went below its grant for
/// another run, so the threads it gave back are not ones it had no use for.
pub fn reach(machine: &Machine, leases: &[Live], own: &Live, gave_way: bool) -> Reach {
    let ticket = &own.lease.ticket;
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = ticket.policy.budget(machine).strictest(kept);
    let look = Look {
        machine,
        leases,
        own,
        room: Room::new(&budget, machine, leases),
    };
    Reach {
        most: look.room.reachable(ticket).max(own.charged_threads()),
        held_back_by: look.held_back(gave_way),
    }
}

struct Look<'a> {
    machine: &'a Machine,
    leases: &'a [Live],
    own: &'a Live,
    room: Room,
}

impl Look<'_> {
    fn held_back(&self, gave_way: bool) -> Option<HeldBack> {
        let ticket = &self.own.lease.ticket;
        // A run inside another one divides what that one has.
        if ticket.ask.claims_only() || !machine_charge(ticket, self.leases) {
            return None;
        }
        let others = beside(self.leases, self.own).next().is_some();
        let others = others.then_some(HeldBack::OtherRuns);
        if self.own.remaining_threads.is_some() {
            return if gave_way {
                others
            } else {
                Some(HeldBack::OwnTests)
            };
        }
        let (now, budget) = (self.own.charged_threads(), self.room.budget_threads());
        if now >= self.room.reachable(ticket) {
            let asked = ticket.ask.threads_max;
            return (asked <= now && asked < budget).then_some(HeldBack::OwnTests);
        }
        if self.taken() >= budget {
            return others;
        }
        if self.own.lease.fixed_width() {
            return self.by_start();
        }
        let memory = self.needs_memory().then_some(HeldBack::Memory);
        memory.or_else(|| self.by_start())
    }

    /// The threads that all runs together hold.
    fn taken(&self) -> u32 {
        beside(self.leases, self.own)
            .map(Live::common_threads)
            .fold(self.own.common_threads(), u32::saturating_add)
    }

    /// Whether the run would have more threads if there were more memory.
    fn needs_memory(&self) -> bool {
        let (own, now) = (self.own, self.own.charged_threads());
        let most = self.room.reachable(&own.lease.ticket);
        if live_width(self.machine, self.leases, own, most) > now {
            return !self.funds_more(most);
        }
        let mut one = own.lease.ticket.clone();
        one.ask = Ask::resources(1, 0);
        // The build that has the folder is its own.
        one.builds = None;
        let why = self.room.fits(&one, None);
        matches!(
            why,
            Err(Reason::Pressure { .. } | Reason::Floor { .. } | Reason::Memory { .. })
        )
    }

    /// Whether there is memory for one more thread, in what the run has or in what it may get.
    fn funds_more(&self, most: u32) -> bool {
        let (lease, now) = (&self.own.lease, self.own.charged_threads());
        let ask = &lease.ticket.ask;
        let external = ask.external_minimum().max(ask.service_bytes);
        let runner = lease.grant.memory.saturating_sub(external);
        // Without a slice nobody can measure the run, nor raise its limit.
        if self.own.slice.is_none() {
            return lease.width_limit(runner) > now;
        }
        let own = (self.own, self.own.held);
        let (grown, _) = live_growth(self.machine, self.leases, own, &[], most, external, None);
        // Such a run starts more for as long as its own cases leave it the memory for one.
        let sampled = ask.grow.filter(|growth| growth.start_cost > 0);
        let fits = sampled.is_some_and(|growth| {
            lease.recorded_limit(runner) > now
                && runner.saturating_sub(self.own.held) >= growth.runner_cost()
        });
        grown > now || fits
    }

    /// What set the width at the start, while the run still has that width.
    fn by_start(&self) -> Option<HeldBack> {
        let (lease, now) = (&self.own.lease, self.own.charged_threads());
        match lease.grant.start? {
            Start::Memory { threads, .. } if threads == now && lease.fixed_width() => {
                Some(HeldBack::Memory)
            }
            Start::Tools { threads } if threads == now => Some(HeldBack::OwnTests),
            _ => None,
        }
    }
}
