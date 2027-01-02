//! The width of a run that may borrow the threads the reserve keeps free, while it is alone, and
//! the part it goes down to once another run comes.

use super::{Room, grow::widened};
use crate::model::{Budget, Machine, Ticket};
use crate::schedule::{Live, machine_charge, share::first_part};

/// The runs beside `own` that hold a part of the machine themselves.
pub fn beside<'a>(leases: &'a [Live], own: &'a Live) -> impl Iterator<Item = &'a Live> {
    let own = own.lease.ticket.registration();
    leases.iter().filter(move |live| {
        let ticket = &live.lease.ticket;
        live.common_threads() > 0
            && ticket.registration() != own
            && !ticket.ask.claims_only()
            && machine_charge(ticket, leases)
    })
}

/// The threads that programs outside fastgate keep busy.
pub fn outside_threads(machine: &Machine, own: &Live, leases: &[Live]) -> u32 {
    let room = Room::new(&own.lease.ticket.policy.budget(machine), machine, leases);
    u32::try_from(room.other_threads).unwrap_or(0)
}

/// How wide `own` may be while no other run holds or waits for threads: every thread of the
/// machine that no other program uses, up to `ceiling`. Its memory, its project's shares and its
/// claims bind it as they bind every growth.
pub fn lent_width(machine: &Machine, leases: &[Live], own: &Live, ceiling: u32) -> u32 {
    let usual = own.lease.ticket.policy.budget(machine);
    let whole = Budget {
        threads: usual.threads.saturating_add(usual.reserve_threads),
        reserve_threads: 0,
        ..usual
    };
    let room = Room::new(&whole, machine, leases);
    let over = u32::try_from(room.over_threads).unwrap_or(0);
    let most = ceiling.min(whole.threads.saturating_sub(over));
    if most <= own.charged_threads() {
        return most;
    }
    widened(&room, machine, leases, own, most, whole.threads)
}

/// The even part of the usual budget for `own`, which can use `wanted` threads, beside the runs
/// that hold a part of the machine and those of `waiting`. One that can use less than its part
/// leaves the rest to the others.
pub fn even_part(
    machine: &Machine,
    leases: &[Live],
    own: &Live,
    wanted: u32,
    waiting: &[Ticket],
) -> u32 {
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = own.lease.ticket.policy.budget(machine).strictest(kept);
    let budget = budget.on_cores(machine.allowed.unwrap_or(machine.threads));
    let room = Room::new(&budget, machine, leases);
    let over = u32::try_from(room.over_threads).unwrap_or(0);
    let holds = beside(leases, own).map(|live| {
        let active = super::grow::peer_charge(machine, live);
        if active < live.common_threads() {
            return active.max(1);
        }
        match live.remaining_threads {
            // It gave the rest back, so it can use no more.
            Some(_) => live.common_threads(),
            None => live
                .lease
                .ticket
                .on_common(live.lease.width_limit(live.lease.grant.memory)),
        }
    });
    let waits = waiting
        .iter()
        .map(|ticket| ticket.on_common(room.reachable(ticket).max(ticket.ask.threads_min)))
        .filter(|&width| width > 0);
    let widest: Vec<u32> = [wanted].into_iter().chain(holds).chain(waits).collect();
    first_part(budget.threads.saturating_sub(over), &widest).max(1)
}
