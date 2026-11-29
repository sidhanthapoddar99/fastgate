//! The room left on the machine for new runs, and whether one ask fits in it.
//!
//! Two ledgers, and an ask must fit both:
//! - fast-gate's own: what its leases hold, against the budget the reserve leaves. Work outside
//!   fast-gate first uses the reserve; once it needs more than the reserve, the budget shrinks by
//!   the excess, so a browser or another agent shrinks what is admitted. Outside CPU is measured
//!   over the last few seconds, as the sampler sets it.
//! - the live floor: available memory now, less what granted runs have not taken yet, must stay
//!   at or above the floor and the memory reserve after the ask, because the reserve is memory
//!   that stays free for work outside fast-gate.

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
    /// The whole lane, of which one edit run takes at most half while another edit run waits.
    lane_total: i64,
    /// Edit runs waiting in this plan, held ones left out.
    edit_waiting: usize,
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
        let others_threads = others_threads(machine, leases);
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
            floor: as_i64(budget.floor.max(budget.reserve_memory)),
            lane_threads: i64::from(budget.lane_threads),
            lane_total: i64::from(budget.lane_threads),
            edit_waiting: 0,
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

    /// Sets how many edit runs wait in this plan, held ones left out.
    pub fn set_edit_waiting(&mut self, n: usize) {
        self.edit_waiting = n;
    }

    /// The threads `t` gets, or why it waits. The floor is checked first, because below it
    /// nothing starts whatever the ledger says.
    pub fn fits(&self, t: &Ticket) -> Result<u32, Reason> {
        if t.ask.claims_only() {
            return self.claims_fit(t).map(|()| 0);
        }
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
        let threads = threads.min(self.share_fits(t)?);
        let threads = self.slot_threads(t, threads.min(i64::from(t.ask.threads_max)))?;
        self.claims_fit(t)?;
        Ok(threads as u32)
    }

    /// The threads and memory `t` may take of the room every run shares: the room, less the free
    /// edit lane for a suite. Load outside fast-gate shrinks a suite's threads, but not the edit
    /// lane's: one more test on a busy machine costs little, and the edit loop must never starve.
    /// Memory has no such exception.
    fn free_for(&self, t: &Ticket) -> (i64, i64) {
        match t.who.class {
            Class::Edit => (self.edit_threads(), self.memory),
            Class::Suite => (
                self.threads - self.lane_threads.max(0),
                self.memory - self.lane_memory.max(0),
            ),
        }
    }

    /// The threads `t`'s project's share leaves it, unbounded without a cap, or why the share
    /// stops it.
    fn share_fits(&self, t: &Ticket) -> Result<i64, Reason> {
        let (used_t, used_m) = self.projects.get(&t.who.project).copied().unwrap_or((0, 0));
        let threads = t.cap.threads.map_or(i64::MAX, |c| i64::from(c) - used_t);
        let memory = t.cap.memory.map_or(i64::MAX, |c| as_i64(c) - used_m);
        if threads < i64::from(t.ask.threads_min) {
            return Err(Reason::ShareThreads {
                need: t.ask.threads_min,
                free: threads.max(0) as u32,
            });
        }
        if memory < as_i64(t.ask.memory) {
            return Err(Reason::ShareMemory {
                need: t.ask.memory,
                free: memory.max(0) as u64,
            });
        }
        Ok(threads)
    }

    /// The threads an edit run may take: the room outside the lane and the free lane, which load
    /// outside fast-gate does not shrink. While another edit run waits, one takes at most half the
    /// lane, so a wide edit run cannot hold up every one-test run behind it.
    fn edit_threads(&self) -> i64 {
        let lane = self.ledger_threads.min(self.lane_threads);
        let all = self.threads.max(lane);
        if self.edit_waiting <= 1 {
            return all;
        }
        let half = ((self.lane_total + 1) / 2).max(1);
        let outside_lane = (self.threads - self.lane_threads.max(0)).max(0);
        all.min(outside_lane + lane.min(half))
    }

    /// `threads`, shrunk so every per-thread slot `t` claims has room for them, or why it waits.
    fn slot_threads(&self, t: &Ticket, mut threads: i64) -> Result<i64, Reason> {
        for (name, slot) in t.ask.slots.iter().filter(|(_, s)| s.per_thread) {
            let free = self.slot_free(name, slot);
            let fit = free / i64::from(slot.count.max(1));
            if fit < i64::from(t.ask.threads_min) {
                return Err(Reason::Slot {
                    name: name.clone(),
                    need: slot.taken(t.ask.threads_min),
                    free: free.max(0) as u32,
                });
            }
            threads = threads.min(fit);
        }
        Ok(threads)
    }

    /// What is free of the slot `name`, by the smallest capacity any run declared.
    fn slot_free(&self, name: &str, slot: &crate::model::Slot) -> i64 {
        let (used, cap) = self.slots.get(name).copied().unwrap_or((0, i64::MAX));
        cap.min(i64::from(slot.capacity)) - used
    }

    /// The named slots and locks `t` claims.
    fn claims_fit(&self, t: &Ticket) -> Result<(), Reason> {
        for (name, slot) in t.ask.slots.iter().filter(|(_, s)| !s.per_thread) {
            let free = self.slot_free(name, slot);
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
            s.0 += i64::from(slot.taken(threads as u32));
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

    /// The threads `t` gets in the edit lane alone, so it takes nothing a run ahead of it waits
    /// for: `threads`, cut to what the lane has free, or `None` when it is no edit run or its
    /// least does not fit there.
    pub fn in_lane(&self, t: &Ticket, threads: u32) -> Option<u32> {
        let lane = i64::from(threads).min(self.lane_threads);
        let fits = t.who.class == Class::Edit
            && lane >= i64::from(t.ask.threads_min)
            && as_i64(t.ask.memory) <= self.lane_memory;
        fits.then_some(lane as u32)
    }

    /// Keeps the slots a starved run asks for, at its least threads, from the runs after it.
    pub fn hold_slots(&mut self, t: &Ticket) {
        for (name, slot) in &t.ask.slots {
            let s = self.slots.entry(name.clone()).or_insert((0, i64::MAX));
            s.0 += i64::from(slot.taken(t.ask.threads_min));
            s.1 = s.1.min(i64::from(slot.capacity));
        }
    }
}

/// The CPU work outside fast-gate's leases, in threads: what the whole machine kept busy over the
/// sampling window, less each lease's measured CPU, or its grant where it has no measure. It is a
/// rate over seconds, never the one-minute load average, which lags and would let a reserve be
/// overcommitted for a minute.
fn others_threads(machine: &Machine, leases: &[Live]) -> i64 {
    let ours: f64 = leases
        .iter()
        .map(|l| l.cpu_threads.unwrap_or(f64::from(l.lease.grant.threads)))
        .sum();
    (machine.busy_threads - ours).max(0.0).ceil() as i64
}

fn as_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
