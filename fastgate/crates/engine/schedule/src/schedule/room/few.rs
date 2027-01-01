//! What the computer has free for a run that fastgate keeps on few threads by its own count alone.

use super::{Reach, beside, reach};
use crate::model::Machine;
use crate::schedule::{Bound, Live, cpu_shares, machine_charge};
use fastgate_base::allowance::HeldBack;

/// A run that has more than this part of the threads it may have is not on few of them: a quarter.
const PART: u32 = 4;

/// How much of what the run uses now stays free beside one more test, for tests that grow: a quarter,
/// as in the run's own table.
const GROWTH: u64 = 4;

/// Room that a live run does not have although it is there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spare {
    /// The most threads that the run could ever get.
    pub most: u32,
    /// The cores that nobody uses.
    pub idle_cores: f64,
    /// The memory that is free.
    pub free_memory: u64,
    /// What one of its tests really uses, and no less than one did in earlier runs.
    pub each: u64,
}

/// The room that `own` lacks for no reason but fastgate's own count of its memory, while its work keeps
/// `in_use` threads busy and more of it waits. `None` when anything else can be the reason: a limit
/// of the user, another run, other programs, memory that is really used, or a number that nobody
/// measured. `bounds` are the cgroups above the run.
pub fn spare(
    machine: &Machine,
    leases: &[Live],
    own: &Live,
    bounds: &[Bound],
    in_use: u32,
) -> Option<Spare> {
    let now = own.charged_threads();
    let settled = own.remaining_threads.is_some() || own.lease.fixed_width();
    let alone = machine_charge(&own.lease.ticket, leases) && beside(leases, own).next().is_none();
    let measured = machine.cpu_window_ms.is_some() && own.held > 0 && in_use > 0;
    if settled || !alone || !measured || machine.stalls().is_some() {
        return None;
    }
    let Reach { most, held_back_by } = reach(machine, leases, own, false);
    if held_back_by != Some(HeldBack::Memory) || now.saturating_mul(PART) > most {
        return None;
    }
    let idle_cores = idle(machine, leases, most)?;
    let growth = own.lease.ticket.ask.grow.unwrap_or_default();
    let each = (own.held / u64::from(in_use)).max(growth.measured);
    let more = each.saturating_add(own.held / GROWTH);
    has_memory(machine, leases, own, bounds, more).then_some(Spare {
        most,
        idle_cores,
        free_memory: machine.memory_available,
        each,
    })
}

/// The cores that nobody uses, when they are at least half of them and programs outside fastgate use
/// less than a quarter of the `most` threads that the run may have.
fn idle(machine: &Machine, leases: &[Live], most: u32) -> Option<f64> {
    let shares = cpu_shares(leases, machine.cpu_window_ms);
    let outside = super::shares::outside_cores(machine, &shares);
    let cores = f64::from(machine.threads);
    let idle = (cores - machine.busy_threads).max(0.0);
    (idle * 2.0 >= cores && outside * f64::from(PART) < f64::from(most)).then_some(idle)
}

/// Whether `more` bytes fit beside what is really used: into what is free above the floor, and into
/// every limit that the user set.
fn has_memory(machine: &Machine, leases: &[Live], own: &Live, bounds: &[Bound], more: u64) -> bool {
    let ticket = &own.lease.ticket;
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = ticket.policy.budget(machine).strictest(kept);
    let peers = leases.iter();
    let peers = peers.filter(|live| live.lease.ticket.registration() != ticket.registration());
    let others = peers.map(Live::charged).fold(0, u64::saturating_add);
    let own_use = (own.held)
        .saturating_add(ticket.ask.external_minimum())
        .saturating_add(more);
    let cap = ticket.cap.strictest(ticket.checkout_cap).resolved(&budget);
    let granted = own.lease.grant.memory;
    let growth = (ticket.ask.grow).map(|growth| growth.live.unwrap_or(granted));
    let mut own_limits = cap.memory.into_iter().chain(growth);
    let above = |bound: &Bound| bound.read.as_ref().is_ok_and(|read| read.room() >= more);
    machine.memory_available >= budget.floor.saturating_add(more)
        && budget.memory >= own_use.saturating_add(others)
        && own_limits.all(|limit| limit >= own_use)
        && bounds.iter().all(above)
}
