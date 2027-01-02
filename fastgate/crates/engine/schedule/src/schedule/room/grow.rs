//! How far a grant grows past its ask, from the room as it is before the grant is taken.

use super::{Room, as_i64};
use crate::model::{Growth, Ticket, most_of};
use crate::schedule::{Bound, Live};

/// Memory and threads that are free at one level: the machine, a project's share or a checkout's.
struct Free {
    memory: i64,
    threads: i64,
}

impl Free {
    /// What `threads` of the free threads may take of the free memory: their equal part.
    fn part(&self, threads: u32) -> u64 {
        let threads = u128::from(threads);
        let free = u128::try_from(self.threads)
            .unwrap_or(0)
            .max(threads)
            .max(1);
        let memory = u128::try_from(self.memory).unwrap_or(0);
        u64::try_from(memory * threads / free).unwrap_or(u64::MAX)
    }

    /// The most a run that asked for `asked` may get here.
    fn most(&self, asked: u64) -> u64 {
        most_of(asked, u64::try_from(self.memory).unwrap_or(0))
    }
}

impl Room {
    /// The memory of the whole machine that `t` could take now.
    pub(in crate::schedule) fn available_to(&self, t: &Ticket) -> i64 {
        self.memory
            .min(self.live.saturating_sub(self.floor))
            .saturating_add(as_i64(self.paid.covered(t)))
    }

    /// As [`Self::available_to`], and no more than a cgroup above the run leaves.
    fn bounded(&self, t: &Ticket, bound: Option<u64>) -> i64 {
        let free = self.available_to(t);
        bound.map_or(free, |bound| free.min(as_i64(bound)))
    }

    /// The memory `t` starts with at least. `bound` is the least room a cgroup above the run leaves.
    pub(in crate::schedule) fn settled(&self, t: &Ticket, bound: Option<u64>) -> u64 {
        least(t, self.bounded(t, bound))
    }

    /// The memory `t` gets with `threads`: what it asked for, or more when its ask may grow. Each
    /// granted thread brings its own memory, but at every level no more than its equal part of
    /// what is free there, so the threads that stay free keep memory for the next run. An ask that
    /// says what it is worth giving gets that on any number of threads. Neither takes more than
    /// `Free::most`. `bound` is the least room a cgroup above the run leaves, and `kept` what the runs that start with it need
    /// at least. A child keeps what it asked for, because its
    /// enclosing grant is what its peers share.
    pub(in crate::schedule) fn grown(
        &self,
        t: &Ticket,
        threads: u32,
        bound: Option<u64>,
        kept: u64,
    ) -> u64 {
        let asked = self.settled(t, bound);
        let Some(growth) = t.ask.grow.filter(|_| t.parent.is_none()) else {
            return asked;
        };
        let machine = Free {
            memory: self.bounded(t, bound),
            threads: self.threads,
        };
        let by_threads = growth
            .base
            .saturating_add(growth.per_thread.saturating_mul(u64::from(threads)));
        let (part, most) = self
            .free_shares(t)
            .into_iter()
            .map(|(free, memory)| Free {
                memory,
                threads: free.min(self.threads),
            })
            .chain([machine])
            .fold((by_threads, growth.most), |(part, most), free| {
                (part.min(free.part(threads)), most.min(free.most(asked)))
            });
        part.max(growth.wanted)
            .min(most)
            .min(
                u64::try_from(self.available_to(t))
                    .unwrap_or(0)
                    .saturating_sub(kept),
            )
            .max(asked)
    }
}

/// The memory `t` starts with at least where `free` is free: its ask, or what is free when that is
/// at least three quarters of an ask fastgate sized itself. Such an ask can be the whole budget, and
/// other programs always hold some of the memory of the machine or of a container, so the rest of it
/// may never be free.
pub(super) fn least(t: &Ticket, free: i64) -> u64 {
    let asked = t.ask.memory;
    let Some(growth) = reducible(t) else {
        return asked;
    };
    match u64::try_from(free) {
        Ok(free) if free >= asked - asked / 4 => asked.min(free).max(minimum(&t.ask, growth)),
        _ => asked,
    }
}

/// A shared service must fit in full beside a runner of known size.
pub(in crate::schedule) fn reducible(t: &Ticket) -> Option<Growth> {
    let growth = t.ask.grow.filter(|_| t.parent.is_none())?;
    (t.ask.shared_memory.is_empty() || growth.min_memory > t.ask.external_minimum())
        .then_some(growth)
}

pub(in crate::schedule) fn minimum(ask: &crate::model::Ask, growth: Growth) -> u64 {
    (ask.memory - ask.memory / 4)
        .max(growth.min_memory)
        .max(growth.known.min(ask.memory))
}

/// Extra CPU for a live run comes only from released threads. Keep its
/// memory, slots and project charges in the room and add no new claims.
pub fn live_width(
    machine: &crate::model::Machine,
    leases: &[crate::schedule::Live],
    own: &crate::schedule::Live,
    ceiling: u32,
) -> u32 {
    let current = own.charged_threads();
    if ceiling <= current || own.remaining_threads.is_some() {
        return current;
    }
    let ticket = &own.lease.ticket;
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = ticket.policy.budget(machine).strictest(kept);
    let room = Room::new(&budget, machine, leases);
    widened(&room, machine, leases, own, ceiling, budget.threads)
}

/// The caller cannot lend itself its own idle threads. A peer can lend only
/// after its new work has had a full interval to start. Unknown counters,
/// restricted CPU sets and partial overlaps keep their whole charge.
pub(super) fn taken(machine: &crate::model::Machine, leases: &[Live], own: &Live) -> u32 {
    super::beside(leases, own)
        .map(|live| peer_charge(machine, live))
        .fold(own.common_threads(), u32::saturating_add)
}

pub(super) fn peer_charge(machine: &crate::model::Machine, live: &Live) -> u32 {
    let width = live.common_threads();
    if machine.allowed.is_none()
        && super::covered(machine.cpu_window_ms, live)
        && live.lease.ticket.overlap.is_none()
        && let Some(busy) = live.cpu_threads
    {
        return width.min(busy.ceil() as u32);
    }
    width
}

/// The ordinary offer already checks host pressure, outside work and local caps.
pub(super) fn widened(
    room: &Room,
    machine: &crate::model::Machine,
    leases: &[Live],
    own: &Live,
    ceiling: u32,
    most: u32,
) -> u32 {
    let current = own.charged_threads();
    let held = taken(machine, leases, own);
    let mut extra = own.lease.ticket.clone();
    extra.ask = crate::model::Ask::resources(ceiling.saturating_sub(current), 0);
    // The build that has the folder is its own.
    extra.builds = None;
    let offer = room.fits(&extra, None).unwrap_or_default();
    current.saturating_add(offer.min(most.saturating_sub(held)))
}

/// The width of a live run and the memory for it, when other runs released threads. The memory is
/// what the run would get if it started now on that width, so growing takes no more than starting
/// late does: at every level at most half of what is free above its first ask. `used` is what the
/// programs of the run hold now without their file cache, which the machine counts as free already.
/// `bounds` are the cgroups above the run and above the process that asked for it. Without the
/// memory for a thread the run does not take it, and a limit that cannot be read gives it none.
/// A live wave takes only what the table priced. The cold request still
/// bounds how much memory the queue can give it when a peer departs.
pub fn live_growth(
    machine: &crate::model::Machine,
    leases: &[Live],
    (own, used): (&Live, u64),
    bounds: &[Bound],
    ceiling: u32,
    external: u64,
    sampled: Option<crate::run_table::Demand>,
) -> (u32, u64) {
    let (current, held) = (own.charged_threads(), own.lease.grant.memory);
    let width = live_width(machine, leases, own, ceiling);
    let funded = |memory: u64| {
        width
            .min(own.lease.width_limit(memory.saturating_sub(external)))
            .max(current)
    };
    let runner = held.saturating_sub(external);
    let on_hand = sampled.map_or_else(
        || funded(held),
        |need| width.min(need.fits(runner)).max(current),
    );
    // A ready wave paid for in full needs no new reservation, even when
    // a departing peer leaves more memory than the cold estimate asked for.
    if sampled.is_some_and(|need| !need.short(width, runner)) {
        return (on_hand, held);
    }
    let Some((waiter, growth)) = starting_now(own, bounds) else {
        return (on_hand, held);
    };
    let Some((room, bound)) = without(machine, leases, (own, used), &waiter) else {
        return (on_hand, held);
    };
    let memory = room.grown(&waiter.ticket, width, bound, 0).max(held);
    if let Some(need) = sampled {
        let next = need.fits(memory.saturating_sub(external)).min(width);
        // The CPU grant can already cover this wave. Compare with the
        // jobs its old memory paid for, keeping every thread it has.
        if !need.short(next, runner) {
            return (on_hand, held);
        }
        return (
            next.max(current),
            external.saturating_add(need.bytes(next)).max(held),
        );
    }
    let next = funded(memory);
    let needed = growth
        .base
        .max(external)
        .saturating_add(growth.per_thread.saturating_mul(next.into()));
    (next, memory.min(needed.max(growth.wanted)).max(held))
}

/// How many of the `wanted` bytes a live run may borrow now, beside the memory of its own. `used` and
/// `bounds` are as in [`live_growth`]. At most half of what is free, and never what another run like
/// this one waits for before it starts. That is what this run first asked for, and not what it holds
/// now: a run gets more than its ask where there is room for it, and to keep that much free as well
/// would leave a small machine nothing to lend.
pub fn live_loan(
    machine: &crate::model::Machine,
    leases: &[Live],
    (own, used): (&Live, u64),
    bounds: &[Bound],
    wanted: u64,
) -> u64 {
    let (held, next) = (own.lease.grant.memory, own.lease.ticket.ask.memory);
    let calm = |_: &_| machine.stalls().is_none();
    let Some((mut waiter, growth)) = starting_now(own, bounds).filter(calm) else {
        return 0;
    };
    let Some((room, bound)) = without(machine, leases, (own, used), &waiter) else {
        return 0;
    };
    waiter.ticket.ask.memory = held;
    waiter.ticket.ask.grow = Some(Growth {
        most: growth.live.unwrap_or(0),
        wanted: held.saturating_add(wanted),
        ..Default::default()
    });
    let free = u64::try_from(room.bounded(&waiter.ticket, bound)).unwrap_or(0);
    let free = free.saturating_sub(held);
    let most = room.grown(&waiter.ticket, 0, bound, next);
    most.saturating_sub(held).min(free / 2)
}

/// The room without `own`, whose programs use `used`, and the least that a cgroup above `waiter`
/// leaves, which is `own` as it asks now. `None` when that cannot be told.
fn without(
    machine: &crate::model::Machine,
    leases: &[Live],
    (own, used): (&Live, u64),
    waiter: &crate::schedule::Waiter,
) -> Option<(Room, Option<u64>)> {
    let others: Vec<_> = leases
        .iter()
        .filter(|live| live.lease.run() != own.lease.run())
        .cloned()
        .collect();
    let bound = room_above(waiter, own, &others)?;
    // What the run itself uses now is no load beside it.
    let mut machine = machine.clone();
    machine.memory_available = machine.memory_available.saturating_add(used);
    machine.busy_threads = (machine.busy_threads - own.cpu_threads.unwrap_or(0.0)).max(0.0);
    let kept = leases.iter().filter_map(|live| live.lease.kept.as_ref());
    let budget = waiter.ticket.policy.budget(&machine).strictest(kept);
    Some((Room::new(&budget, &machine, &others), bound))
}

/// `own` as if it asked now, with what it may still grow to, or `None` when its memory may not grow.
/// It asks for no more than it holds, so where nothing is free it gets nothing new.
fn starting_now(own: &Live, bounds: &[Bound]) -> Option<(crate::schedule::Waiter, Growth)> {
    let mut ticket = own.lease.ticket.clone();
    let mut growth = ticket.ask.grow?;
    growth.per_thread = growth.per_thread.max(growth.each);
    if ticket.ask.service_bytes > 0 {
        growth.per_thread = growth.per_thread.max(growth.runner_cost());
    }
    let held = own.lease.grant.memory;
    ticket.ask.memory = ticket.ask.memory.min(held);
    ticket.ask.grow = Some(Growth {
        most: growth.live?,
        min_memory: growth.min_memory.min(held),
        ..growth
    });
    let waiter = crate::schedule::Waiter {
        ticket,
        bounds: bounds.to_vec(),
        patience: crate::schedule::Patience::None,
    };
    Some((waiter, growth))
}

/// The least room the cgroups of `waiter` leave `own` beside `others`: `Some(None)` without any,
/// and `None` when one cannot be read. Only a cgroup that holds the run's slice counts what is in the
/// slice, so only there is that the run's own to spend again.
fn room_above(
    waiter: &crate::schedule::Waiter,
    own: &Live,
    others: &[Live],
) -> Option<Option<u64>> {
    let spent = crate::schedule::spent_under(others, std::slice::from_ref(waiter));
    let mut least = None;
    for bound in &waiter.bounds {
        let read = bound.read.as_ref().ok()?;
        let taken = spent
            .get(&bound.dir)
            .map_or(0, |spent| spent.other(&waiter.ticket));
        let used = read.used.saturating_sub(own.used_inside(&bound.dir));
        let room = read.max.saturating_sub(used);
        let room = room.saturating_sub(taken);
        least = Some(least.map_or(room, |least: u64| least.min(room)));
    }
    Some(least)
}
