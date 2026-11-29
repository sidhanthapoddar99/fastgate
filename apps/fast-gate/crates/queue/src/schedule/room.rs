//! The room left on the machine for new runs, and whether one ask fits in it.
//!
//! Two ledgers, and an ask must fit both:
//! - fast-gate's own: what its leases hold, against the budget the reserve leaves. Work outside
//!   fast-gate first uses the reserve; once it needs more than the reserve, the budget shrinks by
//!   the excess, so a browser or another agent shrinks what is admitted.
//! - the live floor: available memory now, less what granted runs have not taken yet, must stay
//!   above the floor after the ask.

use super::{Live, Reason};
use crate::machine::Machine;
use crate::model::{Budget, Class, LockMode, Ticket};
use std::collections::BTreeMap;

/// Memory pressure, as `full avg10`, at or above which nothing new starts: a tenth of the time,
/// every task on the machine stalled on memory.
pub const PRESSURE_STOP: f64 = 10.0;

#[derive(Debug, Clone)]
pub struct Room {
    /// Threads left after fast-gate's leases and the load outside it past the reserve.
    threads: i64,
    /// Threads left after fast-gate's leases alone.
    ledger_threads: i64,
    memory: i64,
    /// Available memory now, less grants not yet taken up.
    live: i64,
    floor: i64,
    lane_threads: i64,
    lane_memory: i64,
    pressure: Option<f64>,
    projects: BTreeMap<String, (i64, i64)>,
    slots: BTreeMap<String, (i64, i64)>,
    locks: BTreeMap<String, (u32, bool)>,
}

impl Room {
    pub fn new(budget: &Budget, machine: &Machine, leases: &[Live]) -> Self {
        let held_threads: i64 = leases
            .iter()
            .map(|l| i64::from(l.lease.grant.threads))
            .sum();
        let measured: i64 = leases.iter().filter_map(|l| l.memory_now).map(as_i64).sum();
        let held_memory: i64 = leases.iter().map(Live::charged).map(as_i64).sum();
        let unstarted: i64 = leases.iter().map(Live::unstarted).map(as_i64).sum();
        let others_threads = (machine.load1.ceil() as i64 - held_threads).max(0);
        let in_use = as_i64(
            machine
                .memory_total
                .saturating_sub(machine.memory_available),
        );
        let others_memory = (in_use - measured).max(0);
        let over_threads = (others_threads - i64::from(budget.reserve_threads)).max(0);
        let over_memory = (others_memory - as_i64(budget.reserve_memory)).max(0);
        let mut room = Self {
            threads: i64::from(budget.threads) - held_threads - over_threads,
            ledger_threads: i64::from(budget.threads) - held_threads,
            memory: as_i64(budget.memory) - held_memory - over_memory,
            live: as_i64(machine.memory_available) - unstarted,
            floor: as_i64(budget.floor),
            lane_threads: i64::from(budget.lane_threads),
            lane_memory: as_i64(budget.lane_memory),
            pressure: machine.memory_full10,
            projects: BTreeMap::new(),
            slots: BTreeMap::new(),
            locks: BTreeMap::new(),
        };
        for l in leases {
            room.take(&l.lease.ticket, l.lease.grant.threads, l.charged(), false);
        }
        room
    }

    /// The threads `t` gets, or why it waits. The floor is checked first, because below it
    /// nothing starts whatever the ledger says.
    pub fn fits(&self, t: &Ticket) -> Result<u32, Reason> {
        if let Some(p) = self.pressure.filter(|p| *p >= PRESSURE_STOP) {
            return Err(Reason::Pressure { full10: p });
        }
        let need = as_i64(t.ask.memory);
        if self.live - need < self.floor {
            return Err(Reason::Floor {
                available: self.live.max(0) as u64,
                floor: self.floor as u64,
                need: t.ask.memory,
            });
        }
        let (threads, memory) = self.free_for(t);
        if threads < i64::from(t.ask.threads_min) {
            return Err(Reason::Threads {
                need: t.ask.threads_min,
                free: threads.max(0) as u32,
            });
        }
        if memory < need {
            return Err(Reason::Memory {
                need: t.ask.memory,
                free: memory.max(0) as u64,
            });
        }
        self.claims_fit(t)?;
        Ok(threads.min(i64::from(t.ask.threads_max)) as u32)
    }

    /// The threads and memory `t` may take: the room, less the free edit lane for a suite, and
    /// no more than its project's cap leaves. Load outside fast-gate shrinks a suite's threads,
    /// but not the edit lane's: one more test on a busy machine costs little, and the edit loop
    /// must never starve. Memory has no such exception.
    fn free_for(&self, t: &Ticket) -> (i64, i64) {
        let (mut threads, mut memory) = match t.who.class {
            Class::Edit => {
                let lane = self.ledger_threads.min(self.lane_threads);
                (self.threads.max(lane), self.memory)
            }
            Class::Suite => (
                self.threads - self.lane_threads.max(0),
                self.memory - self.lane_memory.max(0),
            ),
        };
        let (used_t, used_m) = self.projects.get(&t.who.project).copied().unwrap_or((0, 0));
        if let Some(cap) = t.cap.threads {
            threads = threads.min(i64::from(cap) - used_t);
        }
        if let Some(cap) = t.cap.memory {
            memory = memory.min(as_i64(cap) - used_m);
        }
        (threads, memory)
    }

    /// The named slots and locks `t` claims.
    fn claims_fit(&self, t: &Ticket) -> Result<(), Reason> {
        for (name, slot) in &t.ask.slots {
            let (used, cap) = self.slots.get(name).copied().unwrap_or((0, i64::MAX));
            let free = cap.min(i64::from(slot.capacity)) - used;
            if free < i64::from(slot.count) {
                return Err(Reason::Slot {
                    name: name.clone(),
                    need: slot.count,
                    free: free.max(0) as u32,
                });
            }
        }
        for (name, mode) in &t.ask.locks {
            let (shared, exclusive) = self.locks.get(name).copied().unwrap_or((0, false));
            let blocked = exclusive || (*mode == LockMode::Exclusive && shared > 0);
            if blocked {
                return Err(Reason::Lock { name: name.clone() });
            }
        }
        Ok(())
    }

    /// Takes a grant out of the room. A new grant also counts against the live floor; a lease
    /// already running is counted there by its measured use.
    pub fn take(&mut self, t: &Ticket, threads: u32, memory: u64, new: bool) {
        let (threads, memory) = (i64::from(threads), as_i64(memory));
        if new {
            self.threads -= threads;
            self.ledger_threads -= threads;
            self.memory -= memory;
            self.live -= memory;
        }
        if t.who.class == Class::Edit {
            self.lane_threads -= threads;
            self.lane_memory -= memory;
        }
        let used = self.projects.entry(t.who.project.clone()).or_default();
        used.0 += threads;
        used.1 += memory;
        for (name, slot) in &t.ask.slots {
            let s = self.slots.entry(name.clone()).or_insert((0, i64::MAX));
            s.0 += i64::from(slot.count);
            s.1 = s.1.min(i64::from(slot.capacity));
        }
        for (name, mode) in &t.ask.locks {
            let l = self.locks.entry(name.clone()).or_default();
            match mode {
                LockMode::Shared => l.0 += 1,
                LockMode::Exclusive => l.1 = true,
            }
        }
    }

    /// Whether `t` fits in the edit lane alone, so it takes nothing a starved run waits for.
    pub fn fits_lane(&self, t: &Ticket, threads: u32) -> bool {
        t.who.class == Class::Edit
            && i64::from(threads) <= self.lane_threads
            && as_i64(t.ask.memory) <= self.lane_memory
    }
}

fn as_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
