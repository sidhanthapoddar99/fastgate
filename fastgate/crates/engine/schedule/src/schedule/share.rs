//! The threads one suite starts on while others wait beside it.
//!
//! A run keeps its width from start to end, so a poor first width costs the whole run. A suite
//! whose recent runs left threads idle shares the free threads evenly with as many of the suites
//! behind it as it takes to keep those threads busy. And it does not start on a few leftover
//! threads when a running one ends soon enough for it to finish earlier on more. A suite nothing
//! has measured, a run that is no suite, and a run of fixed width start as they would alone.

use super::{Live, Reason, Waiter, walk::Walk};
use crate::model::{Budget, Class, Pace, Ticket};

/// A suite shorter than this starts at once: waiting costs it more than a poor width.
pub const LONG_MS: u64 = 10_000;

/// How fast `t` runs, when it is a suite of its own that can take any width.
pub fn flexible(t: &Ticket) -> Option<Pace> {
    let any_width = t.ask.threads_max > t.ask.threads_min;
    let alone = t.ask.alone || t.parent.is_some();
    (t.who.class == Class::Suite && any_width && !alone)
        .then_some(t.pace)
        .flatten()
}

/// What a suite starts on.
pub(super) struct Width {
    pub threads: u32,
    /// The memory kept for the runs that share the free threads with it.
    pub kept: u64,
}

impl Walk<'_> {
    /// The part of the `offered` threads that `w` takes with `behind` waiting after it, each with
    /// the budget it plans on, in their order.
    pub(super) fn shared(&self, w: &Waiter, offered: u32, behind: &[(&Waiter, Budget)]) -> Width {
        let all = Width {
            threads: offered,
            kept: 0,
        };
        let free = self.room.free_threads();
        let Some(pace) = flexible(&w.ticket).filter(|pace| pace.leaves_idle(offered)) else {
            return all;
        };
        let least = w.ticket.ask.threads_min;
        let mut ahead = self.clone();
        ahead.start(w, least, self.room.settled(&w.ticket));
        let most = pace.runs_to_fill(free) as usize;
        let mut widest = vec![offered];
        let mut kept = 0_u64;
        for (other, budget) in behind {
            if widest.len() >= most {
                break;
            }
            let ask = &other.ticket.ask;
            ahead.room.set_budget(*budget);
            if flexible(&other.ticket).is_none() || ahead.check(other).is_err() {
                continue;
            }
            let memory = ahead.room.settled(&other.ticket);
            ahead.start(other, ask.threads_min, memory);
            kept = kept.saturating_add(memory);
            widest.push(ask.threads_max);
        }
        Width {
            threads: first_part(free, &widest).clamp(least, offered),
            kept,
        }
    }

    /// Why `t` starts later rather than on `threads` now, when that gets it done sooner.
    pub(super) fn too_few(&self, t: &Ticket, threads: u32, leases: &[Live]) -> Option<Reason> {
        let pace = flexible(t).filter(|pace| pace.wall_ms >= LONG_MS)?;
        // What it would start on with the machine to itself and its like.
        let budget = self.room.budget_threads().min(t.ask.threads_max);
        let part = if pace.leaves_idle(budget) {
            budget.div_ceil(pace.runs_to_fill(budget))
        } else {
            budget
        };
        if threads >= part {
            return None;
        }
        let now = pace.wall_at(threads);
        let sooner = leases.iter().any(|live| {
            let lease = &live.lease;
            let more = threads.saturating_add(lease.grant.threads).min(part);
            let usual = lease
                .ticket
                .pace
                .map(|pace| pace.wall_at(lease.grant.threads));
            let left = usual
                .or(lease.ticket.expected_ms)
                .and_then(|usual| left_of(usual, live.age_ms));
            super::machine_charge(&lease.ticket, leases)
                && more > threads
                && left.is_some_and(|left| left.saturating_add(pace.wall_at(more)) < now)
        });
        sooner.then_some(Reason::Threads {
            need: part,
            free: threads,
        })
    }
}

/// The time a run that usually takes `usual` still needs. One that runs late is close to its end
/// more often than not, so it counts for a quarter more. At twice its usual time nothing waits on
/// it, because it may never end.
fn left_of(usual: u64, age: u64) -> Option<u64> {
    let late = || (age < usual.saturating_mul(2)).then_some(usual / 4);
    usual.checked_sub(age).or_else(late)
}

/// The first one's part when `free` threads go round one at a time, each taking no more than its
/// `widest`.
fn first_part(free: u32, widest: &[u32]) -> u32 {
    let mut parts = vec![0_u32; widest.len()];
    let mut left = free;
    while left > 0 {
        let before = left;
        for (part, widest) in parts.iter_mut().zip(widest) {
            if left > 0 && *part < *widest {
                *part += 1;
                left -= 1;
            }
        }
        if left == before {
            break;
        }
    }
    parts.first().copied().unwrap_or(0)
}
