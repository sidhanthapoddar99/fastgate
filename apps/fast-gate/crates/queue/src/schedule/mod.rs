//! The pure core of the queue: given the machine, the budget, the running leases and the waiting
//! tickets, which waiters start now and why each other one waits.
//!
//! Every waiting process runs [`plan`] on the same files under the admission lock, and starts only
//! when the plan grants its own ticket, so the queue keeps one order with no daemon to hold it.

mod order;
mod room;

pub use order::starved;
pub use room::PRESSURE_STOP;

use crate::machine::Machine;
use crate::model::{Budget, Class, Lease, RunId, Ticket};
use room::Room;
use serde::Serialize;
use std::collections::BTreeMap;

/// A lease that is alive, with what its cgroup measures now when it names one.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub lease: Lease,
    pub memory_now: Option<u64>,
    /// The CPU time its cgroup has used so far, in microseconds.
    pub cpu_usec: Option<u64>,
    /// The CPU it kept busy over the sampling window, in threads; `None` when it has no cgroup or
    /// was not sampled twice, and then its grant stands in for it.
    pub cpu_threads: Option<f64>,
    /// How long ago it was granted.
    pub age_ms: u64,
}

/// How long an unmeasured grant counts as not yet taken up against the live floor: about the time
/// a run takes to load its first programs into memory.
pub const SETTLE_MS: u64 = 30_000;

impl Live {
    /// What the lease counts for in fast-gate's ledger: its grant, or more if it uses more.
    pub fn charged(&self) -> u64 {
        self.lease.grant.memory.max(self.memory_now.unwrap_or(0))
    }

    /// The part of its grant the run has not taken up yet, which available memory does not show.
    /// Unmeasured, a young grant counts whole and an old one not at all, because by then its use
    /// is in the machine's numbers.
    pub fn unstarted(&self) -> u64 {
        match self.memory_now {
            Some(now) => self.lease.grant.memory.saturating_sub(now),
            None if self.age_ms < SETTLE_MS => self.lease.grant.memory,
            None => 0,
        }
    }
}

/// A waiting ticket, and the hold on it if there is one.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiter {
    pub ticket: Ticket,
    pub held: Option<HoldBy>,
}

/// What a hold names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HoldBy {
    Run,
    Project,
}

/// Why a run waits.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reason {
    /// `fast-gate queue hold` holds it, or its project.
    Held {
        by: HoldBy,
    },
    /// Memory pressure is at or above [`PRESSURE_STOP`].
    Pressure {
        full10: f64,
    },
    Threads {
        need: u32,
        free: u32,
    },
    Memory {
        need: u64,
        free: u64,
    },
    /// Available memory, less grants not taken up yet, would fall below the floor.
    Floor {
        available: u64,
        floor: u64,
        need: u64,
    },
    /// The cgroup the run asked from leaves less room than it needs.
    Cgroup {
        need: u64,
        room: u64,
    },
    Slot {
        name: String,
        need: u32,
        free: u32,
    },
    Lock {
        name: String,
    },
    /// An earlier run waits for the same lock, and nothing passes it on that lock.
    BehindLock {
        name: String,
        run: RunId,
    },
    /// An earlier run has waited past the bound, and nothing passes it outside the edit lane.
    BehindStarved {
        run: RunId,
    },
    /// A live lease cannot be read, so the room it holds is unknown and nothing starts.
    Damaged {
        run: String,
    },
    /// The run's process has not checked the queue for a while: it is stopped or stuck. It keeps
    /// its place, and the plan keeps no room for it until it checks again.
    Stalled,
}

/// What the plan says about one waiter.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
pub enum Verdict {
    Granted {
        threads: u32,
        memory: u64,
    },
    /// `place` counts from 1 among the runs that are not held; a held run's place is 0.
    Waits {
        reason: Reason,
        place: usize,
    },
}

/// The plan: each waiter's verdict, in the order they were considered, held runs last.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub entries: Vec<(RunId, Verdict)>,
}

impl Plan {
    pub fn verdict(&self, run: &RunId) -> Option<&Verdict> {
        self.entries.iter().find(|(r, _)| r == run).map(|(_, v)| v)
    }

    /// Makes every run that would start wait for `reason` instead, keeping its place.
    pub fn wait_all(&mut self, reason: &Reason) {
        let mut place = 0;
        for (_, v) in &mut self.entries {
            match v {
                Verdict::Granted { .. } => {
                    place += 1;
                    *v = Verdict::Waits {
                        reason: reason.clone(),
                        place,
                    };
                }
                Verdict::Waits { place: p, .. } if *p > 0 => {
                    place += 1;
                    *p = place;
                }
                Verdict::Waits { .. } => {}
            }
        }
    }
}

/// The plan for these waiters on this machine now.
/// How many runs each project has running.
fn per_project(leases: &[Live]) -> BTreeMap<&str, usize> {
    let mut running: BTreeMap<&str, usize> = BTreeMap::new();
    for l in leases {
        *running
            .entry(l.lease.ticket.who.project.as_str())
            .or_default() += 1;
    }
    running
}

pub fn plan(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    now_ms: u64,
) -> Plan {
    let order = order::order(
        waiters,
        &per_project(leases),
        now_ms,
        budget.starve_after_ms,
    );
    let mut room = Room::new(budget, machine, leases);
    room.set_edit_waiting(
        waiters
            .iter()
            .filter(|w| w.held.is_none() && w.ticket.who.class == Class::Edit)
            .count(),
    );
    let mut walk = Walk {
        room,
        locks: BTreeMap::new(),
        starved: None,
    };
    let (mut entries, mut held) = (Vec::new(), Vec::new());
    let mut place = 0;
    for i in order {
        let w = &waiters[i];
        if let Some(by) = w.held {
            let reason = Reason::Held { by };
            held.push((w.ticket.run.clone(), Verdict::Waits { reason, place: 0 }));
            continue;
        }
        place += 1;
        let starved = order::starved(&w.ticket, now_ms, budget.starve_after_ms);
        entries.push((w.ticket.run.clone(), walk.decide(&w.ticket, starved, place)));
    }
    entries.append(&mut held);
    Plan { entries }
}

/// The state of one pass over the order.
struct Walk {
    room: Room,
    /// Each lock an earlier waiter waits on, with that waiter.
    locks: BTreeMap<String, RunId>,
    /// The first starved waiter that did not fit.
    starved: Option<RunId>,
}

impl Walk {
    fn decide(&mut self, t: &Ticket, starved: bool, place: usize) -> Verdict {
        match self.check(t) {
            Ok(threads) => {
                self.room.take(t, threads, t.ask.memory, true);
                Verdict::Granted {
                    threads,
                    memory: t.ask.memory,
                }
            }
            Err(reason) => {
                if starved && self.starved.is_none() {
                    self.starved = Some(t.run.clone());
                }
                for name in t.ask.locks.keys() {
                    self.locks.entry(name.clone()).or_insert(t.run.clone());
                }
                Verdict::Waits { reason, place }
            }
        }
    }

    fn check(&self, t: &Ticket) -> Result<u32, Reason> {
        if let Some(room) = t.cgroup_room.filter(|r| *r < t.ask.memory) {
            return Err(Reason::Cgroup {
                need: t.ask.memory,
                room,
            });
        }
        for name in t.ask.locks.keys() {
            if let Some(run) = self.locks.get(name) {
                let (name, run) = (name.clone(), run.clone());
                return Err(Reason::BehindLock { name, run });
            }
        }
        let threads = self.room.fits(t)?;
        match &self.starved {
            Some(run) if !self.room.fits_lane(t, threads) => {
                Err(Reason::BehindStarved { run: run.clone() })
            }
            _ => Ok(threads),
        }
    }
}

/// Why `t` could never start on this machine, whatever else runs, or `None` when it can.
pub fn never_fits(budget: &Budget, machine: &Machine, t: &Ticket) -> Option<String> {
    let ask = &t.ask;
    let (mut threads, mut memory) = (budget.threads, budget.memory);
    if t.who.class == Class::Suite {
        threads = threads.saturating_sub(budget.lane_threads);
        memory = memory.saturating_sub(budget.lane_memory);
    }
    threads = t.cap.threads.map_or(threads, |c| c.min(threads));
    memory = t.cap.memory.map_or(memory, |c| c.min(memory));
    memory = memory.min(machine.memory_total.saturating_sub(budget.floor));
    if ask.threads_min > threads {
        return Some(format!(
            "it needs at least {} threads, and fast-gate may hold at most {threads} for it",
            ask.threads_min
        ));
    }
    if ask.memory > memory {
        return Some(format!(
            "it needs {}, and fast-gate may hold at most {} for it",
            crate::bytes(ask.memory),
            crate::bytes(memory)
        ));
    }
    let slot = ask
        .slots
        .iter()
        .find(|(_, s)| s.taken(ask.threads_min) > s.capacity);
    slot.map(|(name, s)| {
        let need = s.taken(ask.threads_min);
        format!("it needs {need} of `{name}`, which has {}", s.capacity)
    })
}

#[cfg(test)]
mod tests;
