//! The threads one suite starts on while others wait beside it.
//!
//! A running command keeps its width, so a poor first width can delay its whole suite. A suite
//! whose recent runs leave threads idle on the machine to itself divides the threads no run of
//! fastgate holds evenly with the suites waiting behind it: as many of them at once as ends them all
//! soonest at its pace, and never so many that one gets fewer than its floor. A moment of load
//! outside fastgate shrinks what is free, not the parts, so it holds back the last of them rather
//! than leave one on a thread for life. A measured edit can also wait for a run that ends soon
//! enough to finish earlier on more threads. It keeps its priority and never splits its offer.

use super::walk::{Pass, Walk};
use super::{Live, Reason, Waiter};
use crate::model::{Ask, Budget, Class, Pace, Start, Ticket};

/// A suite that ends within this on the threads it is offered starts at once: waiting costs it more
/// than a poor width. One that is short on many threads can still take long on a few.
pub const LONG_MS: u64 = 10_000;

/// How fast `t` runs, when it is a suite of its own that can take any width.
pub fn flexible(t: &Ticket) -> Option<Pace> {
    variable(t).filter(|_| t.who.class == Class::Suite)
}

/// The pace only helps when this ticket can use a wider offer from the shared pool.
fn variable(t: &Ticket) -> Option<Pace> {
    let any_width = t.ask.threads_max > t.ask.threads_min;
    let alone = t.ask.alone || t.parent.is_some();
    t.pace.filter(|_| any_width && !alone)
}

/// The time still available to wait for a better width. An edit spends at most the
/// settling limit in total, including any time it already spent in line.
fn remaining_wait(t: &Ticket, waited_ms: u64) -> u64 {
    let limit = t.wider_ms.unwrap_or(t.policy.starve_after_ms);
    let limit = match t.who.class {
        Class::Edit => limit.min(super::SETTLE_MOST_MS),
        Class::Suite => limit,
    };
    limit.saturating_sub(waited_ms)
}

/// The width of each run when only runs like this one share the machine.
fn useful_width(pace: Pace, budget: u32) -> u32 {
    if pace.leaves_idle(budget) {
        budget.div_ceil(pace.runs_to_fill(budget))
    } else {
        budget
    }
}

/// What a suite starts on.
pub(super) struct Width {
    offered: u32,
    pub threads: u32,
    pub memory: u64,
}

impl Width {
    /// Only the planner sees both the offer before charging for threads
    /// and the width the first tools can use.
    pub(super) fn start(&self, ask: &Ask) -> Option<Start> {
        let threads = self.threads;
        if threads == 0 {
            return None;
        }
        if threads < self.offered {
            return Some(Start::Memory {
                threads,
                runner: self.memory.saturating_sub(ask.service_bytes),
                each: ask.grow?.runner_cost(),
            });
        }
        let asked = ask.threads_max;
        Some(if threads < asked {
            Start::Threads {
                available: threads,
                asked,
            }
        } else {
            Start::Tools { threads }
        })
    }
}

/// An earlier offer counts against the bounds it requested. A live slice may
/// also be inside a cgroup that was not on the original ticket.
enum Ending<'a> {
    Running(&'a Live),
    Offered(&'a Waiter),
}

impl Ending<'_> {
    fn memory(self, walk: &Walk<'_>, w: &Waiter, caps: [(i64, i64); 2], bytes: u64) -> u64 {
        let owner = match self {
            Self::Running(live) => &live.lease.ticket.who,
            Self::Offered(other) => &other.ticket.who,
        };
        let same = owner.project == w.ticket.who.project;
        let local = same && owner.worktree == w.ticket.who.worktree;
        let credit = |paid: bool| if paid { bytes } else { 0 };
        let bound = walk.bound_after(w, |dir| {
            credit(match self {
                Self::Running(live) => live.charged_under(dir),
                Self::Offered(other) => other.bounds.iter().any(|b| b.dir == dir),
            })
        });
        let [(_, project), (_, checkout)] = caps;
        (project.max(0) as u64)
            .saturating_add(credit(same))
            .min((checkout.max(0) as u64).saturating_add(credit(local)))
            .min(bound.unwrap_or(u64::MAX))
    }
}

/// Check smaller grants in the same walk that counts the suites sharing CPU.
/// No part can go below what that waiter would accept if it arrived last.
struct Parts {
    free: u64,
    left: u64,
    largest: u64,
    count: usize,
}

impl Parts {
    fn new(walk: &Walk<'_>, w: &Waiter) -> Option<Self> {
        let free = u64::try_from(walk.room.available_to(&w.ticket)).ok()?;
        let free = free.min(walk.bound(w).unwrap_or(u64::MAX));
        let largest = minimum(&w.ticket)?;
        (!walk.passing && free / 2 >= largest).then_some(Self {
            free,
            left: free,
            largest,
            count: 1,
        })
    }

    fn include(&mut self, w: &Waiter, limit: u32) {
        if let Some(least) = minimum(&w.ticket)
            && self.count < limit as usize
            && self.free / (self.count as u64 + 1) >= least.max(self.largest)
        {
            self.count += 1;
            self.left -= least;
            self.largest = self.largest.max(least);
        }
    }
}

pub(super) fn minimum(t: &Ticket) -> Option<u64> {
    let g = t.ask.grow?;
    (g.known > 0
        && g.base == 0
        && t.ask.shared_memory.is_empty()
        && t.ask.slots.is_empty()
        && t.cap.is_empty()
        && t.checkout_cap.is_empty()
        && t.ask.threads_min == 1)
        .then(|| super::room::minimum(&t.ask, g))
}

impl Walk<'_> {
    /// The part of the `offered` threads that `w` takes with `behind` waiting after it, each with
    /// the budget it plans on, in their order.
    pub(super) fn shared(&self, w: &Waiter, offered: u32, behind: &[(&Waiter, Budget)]) -> Width {
        let ordinary = |offered, kept| {
            let memory = self.grant_memory(w, offered, kept);
            let ask = &w.ticket.ask;
            let threads = ask.runner_width(offered, memory.saturating_sub(ask.service_bytes));
            Width {
                offered,
                threads,
                memory,
            }
        };
        // Whether it leaves threads idle is a matter of the whole machine, the same at every place
        // of the walk, so each suite that waits with it reaches the same part.
        let whole = self.room.budget_threads().min(w.ticket.ask.threads_max);
        let Some(pace) = flexible(&w.ticket).filter(|_| !behind.is_empty()) else {
            return ordinary(offered, 0);
        };
        let idle = pace.leaves_idle(whole);
        let mut parts = Parts::new(self, w);
        if !idle && parts.is_none() {
            return ordinary(offered, 0);
        }
        let threads = self.room.unleased_threads();
        let floor = self.floor(&w.ticket).max(1);
        let least = w.ticket.ask.threads_min;
        let mut ahead = self.clone();
        ahead.start(w, least, self.settled(w));
        let mut widest = vec![offered];
        let mut memories = Vec::new();
        for (other, budget) in behind {
            if other.ticket.on_common(other.ticket.ask.threads_max) == 0 {
                continue;
            }
            ahead.room.builds_apart();
            if widest.len() >= (threads / floor).max(1) as usize {
                break;
            }
            let ask = &other.ticket.ask;
            ahead.room.set_budget(*budget);
            if flexible(&other.ticket).is_none() {
                continue;
            }
            let check = ahead.check(other);
            if let Some(p) = &mut parts
                && matches!(
                    check,
                    Ok(_)
                        | Err(Reason::Memory { .. } | Reason::Floor { .. } | Reason::Cgroup { .. })
                )
                && other.bounds == w.bounds
                && other.ticket.policy == w.ticket.policy
            {
                p.include(other, threads / floor);
            }
            if check.is_err() {
                continue;
            }
            let memory = ahead.settled(other);
            memories.push(ahead.room.incremental(&other.ticket, ahead.bound(other)));
            ahead.start(other, ask.threads_min, memory);
            widest.push(other.ticket.on_common(ask.threads_max));
        }
        widest.truncate(if idle {
            sharers(pace, threads, widest.len())
        } else {
            1
        });
        let kept = memories
            .iter()
            .take(widest.len() - 1)
            .fold(0_u64, |all, m| all.saturating_add(*m));
        let old = ordinary(first_part(threads, &widest).clamp(least, offered), kept);
        if let Some(p) = parts
            && p.count > 1
            && p.left < old.memory
            && sharers(pace, threads, p.count) == p.count
        {
            let threads = threads.div_ceil(p.count as u32).min(offered);
            let part = p.free / p.count as u64;
            let memory = ordinary(threads, 0).memory.min(part);
            if memory < old.memory && threads >= least {
                return Width {
                    offered: threads,
                    threads,
                    memory,
                };
            }
        }
        old
    }

    /// Where and when CPU and private runner memory become available together.
    fn endings<'a>(
        &'a self,
        leases: &'a [Live],
    ) -> impl Iterator<Item = (Ending<'a>, u32, u64, u64)> + 'a {
        let active = leases.iter().filter_map(move |live| {
            let lease = &live.lease;
            let expected = usual(&lease.ticket, lease.grant.threads)?;
            let left = left_of(expected, live.age_ms)?;
            super::machine_charge(&lease.ticket, leases).then(|| {
                (
                    Ending::Running(live),
                    self.room.ending_threads(live),
                    live.charged()
                        .saturating_sub(lease.ticket.ask.external_minimum()),
                    left,
                )
            })
        });
        let planned = self
            .planned
            .iter()
            .map(|&(other, threads, bytes, left)| (Ending::Offered(other), threads, bytes, left));
        active.chain(planned)
    }

    /// Wait only when a wider grant can finish sooner within this waiter's patience.
    pub(super) fn too_few(&self, w: &Waiter, width: &Width, pass: &Pass<'_>) -> Option<Reason> {
        let t = &w.ticket;
        let threads = width.threads;
        let pace = variable(t)?;
        let now = pace.wall_at(threads);
        let may_wait = remaining_wait(t, pass.waited_ms);
        if now < LONG_MS || may_wait == 0 {
            return None;
        }
        let part = useful_width(pace, self.room.budget_threads().min(t.ask.threads_max));
        if threads >= part {
            return None;
        }
        let caps = (t.ask.service_bytes > 0).then(|| self.room.free_shares(t));
        let sooner = self
            .endings(pass.leases)
            .any(|(ending, released, bytes, left)| {
                if left >= may_wait {
                    return false;
                }
                let offered = width.offered.saturating_add(released).min(part);
                let memory = caps.map_or(width.memory, |caps| {
                    width
                        .memory
                        .saturating_add(bytes)
                        .min(t.ask.grow.map_or(width.memory, |g| g.most))
                        .min(ending.memory(self, w, caps, bytes))
                });
                let more = t
                    .ask
                    .runner_width(offered, memory.saturating_sub(t.ask.service_bytes));
                more > threads && left.saturating_add(pace.wall_at(more)) < now
            });
        sooner.then_some(Reason::Threads {
            need: part,
            free: threads,
            outside: None,
        })
    }
}

pub(super) fn usual(ticket: &Ticket, threads: u32) -> Option<u64> {
    ticket
        .pace
        .map(|pace| pace.wall_at(threads))
        .or(ticket.expected_ms)
}

/// The time a run that usually takes `usual` still needs. One that runs late is close to its end
/// more often than not, so it counts for a quarter more. At twice its usual time nothing waits on
/// it, because it may never end.
pub(super) fn left_of(usual: u64, age: u64) -> Option<u64> {
    let late = || (age < usual.saturating_mul(2)).then_some(usual / 4);
    usual.checked_sub(age).or_else(late)
}

/// How many of `waiting` suites at `pace` share `threads` at once, each on an even part: the count
/// that ends them all soonest, taken in turns, and the fewest of equal counts, because then the
/// first of them ends sooner.
fn sharers(pace: Pace, threads: u32, waiting: usize) -> usize {
    (1..=waiting.max(1))
        .min_by_key(|&at_once| {
            let turns = waiting.div_ceil(at_once) as u64;
            let part = threads / u32::try_from(at_once).unwrap_or(u32::MAX);
            turns.saturating_mul(pace.wall_at(part))
        })
        .unwrap_or(1)
}

/// The first one's part when `free` threads go round one at a time, each taking no more than its
/// `widest`.
pub(super) fn first_part(free: u32, widest: &[u32]) -> u32 {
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
