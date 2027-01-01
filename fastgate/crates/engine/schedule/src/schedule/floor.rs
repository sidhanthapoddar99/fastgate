//! The fewest threads a long suite starts on.
//!
//! Running programs read their width at startup. A later release can fund
//! another job, but cannot give a running program a larger memory limit. The
//! threads it lacks are often held only for a moment: runs that start together do their own
//! start-up work outside any lease, and that reads as load outside fastgate for a second or two.
//! So a long suite offered fewer threads than its floor waits for its settle time, then starts on
//! what it is offered. That time runs only while it is offered some, not while it waits for one.
//! Waiting longer for a lease that ends soon is `too_few`'s rule, which runs first.

use super::share::{self, LONG_MS};
use super::walk::{Pass, Walk};
use super::{Live, Patience, Reason, Room, Waiter};
use crate::model::{Class, Grant, Lease, Machine, Pace, Ticket};

/// The floor is this part of the most threads the suite could hold with nothing else running...
const FLOOR_PART: u32 = 4;
/// ...and never fewer than this many threads.
const FLOOR_LEAST: u32 = 2;
/// The settle time is this part of the suite's best recorded wall time...
const SETTLE_PART: u64 = 20;
/// ...within these bounds. A suite nothing has measured waits for the most, because most programs
/// keep the width they start on, and for the least when no run that holds threads can give one
/// back within the most.
const SETTLE_LEAST_MS: u64 = 1_000;
pub const SETTLE_MOST_MS: u64 = 10_000;

/// How long a suite the floor holds waits for it beside `leases`, or `None` when the floor leaves
/// `t` alone: a run that is no suite of its own, has a fixed width, is known to end within
/// [`LONG_MS`] on the `offered` threads, or was measured but has no pace, because it must start
/// before it could wait for a better width. A suite nothing has measured may be long, so the floor
/// holds it.
fn settle_ms(t: &Ticket, offered: u32, leases: &[Live]) -> Option<u64> {
    let suite = t.who.class == Class::Suite
        && t.ask.threads_max > t.ask.threads_min
        && !t.ask.alone
        && t.parent.is_none();
    if !suite {
        return None;
    }
    match (t.pace, t.expected_ms) {
        (None, None) if leases.iter().any(|live| may_free(live, leases)) => Some(SETTLE_MOST_MS),
        (None, None) => Some(SETTLE_LEAST_MS),
        (None, Some(_)) => None,
        (Some(pace), expected) => {
            let best = expected.map_or(pace.wall_ms, |ms| ms.min(pace.wall_ms));
            let now = Pace {
                wall_ms: best,
                ..pace
            }
            .wall_at(offered);
            (now >= LONG_MS).then(|| (best / SETTLE_PART).clamp(SETTLE_LEAST_MS, SETTLE_MOST_MS))
        }
    }
}

/// Whether `live` may leave threads to others within the longest settle time: it is so young that
/// its whole grant still counts, nothing says how long it takes, or it ends by then. What an
/// older one leaves idle is offered already.
fn may_free(live: &Live, leases: &[Live]) -> bool {
    let ticket = &live.lease.ticket;
    if live.common_threads() == 0 || !super::machine_charge(ticket, leases) {
        return false;
    }
    let ends =
        |usual| share::left_of(usual, live.age_ms).is_some_and(|left| left <= SETTLE_MOST_MS);
    !live.can_share_cpu(0) || share::usual(ticket, live.lease.grant.threads).is_none_or(ends)
}

/// The fewest threads `t` starts on in `room` when it is a long suite: a part of the most it could
/// hold with nothing else running, and never more than that most.
fn floor(room: &Room, t: &Ticket) -> u32 {
    let most = room.reachable(t);
    FLOOR_LEAST.max(most / FLOOR_PART).min(most)
}

/// The waiting run `t` as if it had just started beside `leases` on its floor, with the memory it
/// asks for. Room that is left for this lease is room `t` can start in.
pub fn expected(machine: &Machine, leases: &[Live], t: &Ticket) -> Live {
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = t.policy.budget(machine).strictest(kept);
    let floor = floor(&Room::new(&budget, machine, leases), t);
    Live {
        lease: Lease {
            ticket: t.clone(),
            grant: Grant {
                start: None,
                reserve: None,
                threads: floor.max(t.ask.threads_min),
                memory: t.ask.memory,
                at_ms: 0,
                order: None,
            },
            kept: None,
        },
        memory_now: None,
        held: 0,
        in_limits: 0,
        promised: None,
        remaining_threads: None,
        cpu_threads: None,
        cpu_us: None,
        age_ms: 0,
        grown_ms: None,
        narrowed_at_ms: None,
        slice: None,
    }
}

impl Walk<'_> {
    /// [`floor`] in the room this pass has left.
    pub(super) fn floor(&self, t: &Ticket) -> u32 {
        floor(&self.room, t)
    }

    /// The threads `w` is offered, when another process's run that waits for its floor may start on
    /// them before the run that plans looks again.
    pub(super) fn may_start_first(
        &self,
        w: &Waiter,
        reason: &Reason,
        pass: &Pass<'_>,
    ) -> Option<u32> {
        let Reason::Narrow { free, .. } = *reason else {
            return None;
        };
        let settle = settle_ms(&w.ticket, free, pass.leases);
        let settled = settle.is_some_and(|ms| pass.waited_ms >= ms);
        (w.patience == Patience::Its && settled).then_some(free)
    }

    /// Why `w`, offered `offered` threads beside `leases`, waits for its floor instead. The floor
    /// is never more than it could hold with nothing else running, so a run alone on an idle
    /// machine never waits for it.
    pub(super) fn below_floor(&self, w: &Waiter, offered: u32, leases: &[Live]) -> Option<Reason> {
        let need = self.floor(&w.ticket);
        if offered >= need {
            return None;
        }
        let waited = match w.patience {
            Patience::None => return None,
            Patience::Since(ms) => ms,
            Patience::Its => 0,
        };
        let within_ms = settle_ms(&w.ticket, offered, leases)?.checked_sub(waited)?;
        (within_ms > 0).then_some(Reason::Narrow {
            need,
            free: offered,
            within_ms,
            outside: self.room.outside(need),
        })
    }
}
