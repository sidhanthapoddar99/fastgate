//! The room left on the machine for new runs, and whether one ask fits in it.
//!
//! Two ledgers, and an ask must fit both:
//! - fastgate's own: what its leases hold against the budget the reserve leaves. Outside CPU
//!   past the reserve shrinks the thread budget, using the sampler's recent window.
//! - the live floor: available memory now, less every existing grant, must stay at or above
//!   the floor and the memory reserve after the ask. Independent usage reads cannot credit a
//!   grant: the kernel may already have returned those bytes to available memory.

use super::{Live, Reason, child::Children};
use crate::model::{Budget, Cap, LockMode, Machine, Registration, Ticket};
use std::collections::BTreeMap;
use std::path::PathBuf;

mod grow;

/// Memory pressure, as `full avg10`, at or above which nothing new starts: a tenth of the time,
/// every task on the machine stalled on memory.
pub const PRESSURE_STOP: f64 = 10.0;

#[derive(Debug, Clone)]
pub(super) struct Room {
    budget: Budget,
    other_threads: i64,
    available: u64,
    /// Threads left after fastgate's leases and the load outside it past the reserve.
    threads: i64,
    /// The load outside fastgate past the reserve, which `threads` already leaves out.
    over_threads: i64,
    memory: i64,
    /// Available memory now, less outstanding grants.
    live: i64,
    floor: i64,
    /// A run that runs alone and holds a lease, granted in this plan or before.
    alone: Option<Registration>,
    /// Whether any run holds a lease, granted in this plan or before.
    busy: bool,
    pressure: Option<f64>,
    projects: BTreeMap<String, ProjectShare>,
    children: Children,
    slots: BTreeMap<String, (i64, i64)>,
    locks: BTreeMap<String, (u32, bool)>,
}

#[derive(Debug, Clone, Default)]
struct ProjectShare {
    total: Share,
    checkouts: BTreeMap<PathBuf, Share>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Share {
    threads: i64,
    memory: i64,
    cap: Cap,
}

impl Share {
    fn free(self, cap: Cap, budget: &Budget) -> (i64, i64) {
        let cap = self.cap.strictest(cap).resolved(budget);
        (
            cap.threads
                .map_or(i64::MAX, |maximum| i64::from(maximum) - self.threads),
            cap.memory
                .map_or(i64::MAX, |maximum| as_i64(maximum) - self.memory),
        )
    }

    fn charge(&mut self, threads: i64, memory: i64) {
        self.threads += threads;
        self.memory = self.memory.saturating_add(memory);
    }
}

impl Room {
    pub(super) fn new(budget: &Budget, machine: &Machine, leases: &[Live]) -> Self {
        let held_threads: i64 = leases
            .iter()
            .filter(|l| super::machine_charge(&l.lease.ticket, leases))
            .map(|l| i64::from(l.charged_threads()))
            .sum();
        let held_memory = leases
            .iter()
            .filter(|l| super::machine_charge(&l.lease.ticket, leases))
            .map(Live::charged)
            .map(as_i64)
            .fold(0_i64, i64::saturating_add);
        let others_threads = others_threads(machine, leases);
        let over_threads = (others_threads - i64::from(budget.reserve_threads)).max(0);
        let mut room = Self {
            budget: *budget,
            other_threads: others_threads,
            available: machine.memory_available,
            threads: i64::from(budget.threads) - held_threads - over_threads,
            over_threads,
            memory: as_i64(budget.memory) - held_memory,
            live: as_i64(machine.memory_available) - held_memory,
            floor: as_i64(budget.floor.max(budget.reserve_memory)),
            alone: None,
            busy: false,
            pressure: machine.memory_full10,
            projects: BTreeMap::new(),
            children: Children::from_live(leases),
            slots: BTreeMap::new(),
            locks: BTreeMap::new(),
        };
        for l in leases {
            room.take(&l.lease.ticket, l.charged_threads(), l.charged(), false);
        }
        room
    }

    /// The threads no run of fastgate's holds, granted in this plan or before, whatever the load
    /// outside it: what runs that wait together divide among themselves.
    pub(super) fn unleased_threads(&self) -> u32 {
        u32::try_from((self.threads + self.over_threads).max(0)).unwrap_or(u32::MAX)
    }

    pub(super) fn budget_threads(&self) -> u32 {
        self.budget.threads
    }

    /// The most threads `t` could hold with nothing else running: its own most, the budget, the
    /// strictest caps on its project and checkout, and every per-thread slot it claims.
    pub(super) fn reachable(&self, t: &Ticket) -> u32 {
        let project = self.projects.get(&t.who.project);
        let checkout = project.and_then(|p| p.checkouts.get(&t.who.worktree));
        let cap = [project.map(|p| p.total), checkout.copied()]
            .into_iter()
            .flatten()
            .map(|share| share.cap)
            .fold(t.cap.strictest(t.checkout_cap), Cap::strictest)
            .resolved(&self.budget);
        let slots = t.ask.slots.values().filter(|s| s.per_thread);
        [t.ask.threads_max, self.budget.threads]
            .into_iter()
            .chain(cap.threads)
            .chain(slots.map(|s| s.capacity / s.count.max(1)))
            .min()
            .unwrap_or(0)
    }

    pub(super) fn build_memory_room(&self) -> u64 {
        if self.pressure.is_some_and(|value| value >= PRESSURE_STOP) {
            return 0;
        }
        self.memory.min(self.live.saturating_sub(self.floor)).max(0) as u64
    }

    /// A different waiter may have a tighter budget. Keep all existing debits and rebase the
    /// remaining resources onto its own policy plus every committed or projected grant's reserve.
    pub(super) fn set_budget(&mut self, next: Budget) {
        let previous = self.budget;
        let change = |old: u64, new: u64| as_i64(new) - as_i64(old);
        let delta = change(u64::from(previous.threads), u64::from(next.threads));
        let excess = |b: Budget| (self.other_threads - i64::from(b.reserve_threads)).max(0);
        self.threads += delta + excess(previous) - excess(next);
        self.memory = self
            .memory
            .saturating_add(change(previous.memory, next.memory));
        self.floor = as_i64(next.floor.max(next.reserve_memory));
        self.budget = next;
    }

    pub(super) fn alone_blocks(&self, t: &Ticket) -> Option<Reason> {
        self.alone
            .as_ref()
            .filter(|owner| !self.children.has_ancestor(t, owner))
            .map(|owner| Reason::BehindAlone {
                run: owner.run.clone(),
            })
    }

    pub(super) fn fit_child(
        &self,
        t: &Ticket,
        parent: &Registration,
        hard_max: u64,
    ) -> Result<u32, Reason> {
        if let Some(reason) = self.alone_blocks(t) {
            return Err(reason);
        }
        let threads = self.children.fit(t, parent, hard_max)?;
        self.fit_claims(t, threads)
    }

    pub(super) fn fits(&self, t: &Ticket) -> Result<u32, Reason> {
        if let Some(reason) = self.alone_blocks(t) {
            return Err(reason);
        }
        if t.ask.claims_only() {
            return self.claims_fit(t).map(|()| 0);
        }
        if t.ask.alone && self.busy {
            return Err(Reason::RunsAlone);
        }
        if let Some(p) = self.pressure.filter(|p| *p >= PRESSURE_STOP) {
            return Err(Reason::Pressure { full10: p });
        }
        let need = as_i64(self.settled(t));
        let demand = as_i64(t.admission_memory()).min(need);
        if self.live - demand < self.floor {
            return Err(Reason::Floor {
                available: self.live.max(0) as u64,
                floor: self.floor as u64,
                need: t.admission_memory(),
                machine_available: self.available,
                charged: as_i64(self.available).saturating_sub(self.live).max(0) as u64,
                reserve: self.budget.reserve_memory,
            });
        }
        let (threads, memory) = (self.threads, self.memory);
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
        self.fit_claims(t, threads)
    }

    fn fit_claims(&self, t: &Ticket, threads: i64) -> Result<u32, Reason> {
        let threads = threads.min(self.share_fits(t)?);
        let threads = self.slot_threads(t, threads.min(i64::from(t.ask.threads_max)))?;
        self.claims_fit(t)?;
        Ok(threads as u32)
    }

    /// Whether `t` could start were every thread and byte of the budget free, with its project's
    /// share, its slots and its claims as they are now. Only such a run gains from the runs after
    /// it being held back: holding them back frees shared room, and nothing else.
    pub(super) fn could_start_freed(&self, t: &Ticket) -> bool {
        let min = i64::from(t.ask.threads_min);
        self.attainable(t)
            && self.share_fits(t).is_ok_and(|n| n >= min)
            && self
                .slot_threads(t, i64::from(t.ask.threads_max))
                .is_ok_and(|n| n >= min)
            && self.claims_fit(t).is_ok()
    }

    pub(super) fn attainable(&self, t: &Ticket) -> bool {
        self.budget.threads >= t.ask.threads_min
            && self.budget.memory >= t.ask.memory
            && self.available.saturating_sub(self.floor as u64) >= t.admission_memory()
    }

    /// The threads `t`'s project's share leaves it, unbounded without a cap, or why the share
    /// stops it.
    pub(super) fn share_fits(&self, t: &Ticket) -> Result<i64, Reason> {
        let project = self.projects.get(&t.who.project);
        let checkout = project.and_then(|p| p.checkouts.get(&t.who.worktree));
        let (project_threads, project_memory) = project
            .map(|p| p.total)
            .unwrap_or_default()
            .free(t.cap, &self.budget);
        let (local_threads, local_memory) = checkout
            .copied()
            .unwrap_or_default()
            .free(t.checkout_cap, &self.budget);
        let credit = self.children.share_credit(t);
        let (threads, memory) = (
            project_threads
                .saturating_add(i64::from(credit.project.0))
                .min(local_threads.saturating_add(i64::from(credit.checkout.0))),
            project_memory
                .saturating_add(as_i64(credit.project.1))
                .min(local_memory.saturating_add(as_i64(credit.checkout.1))),
        );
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

    /// Takes a grant out of the room. Existing grants were already charged against both ledgers
    /// when this room was made.
    pub(super) fn take(&mut self, t: &Ticket, threads: u32, memory: u64, new: bool) {
        self.busy |= !t.ask.claims_only();
        let top = self.children.charges_machine(t);
        if t.ask.alone && top {
            self.alone = Some(t.registration());
        }
        let (project_covered, checkout_covered) = self.children.coverage(t);
        if new {
            self.children.take(t, threads, memory);
        }
        let (threads, memory) = (i64::from(threads), as_i64(memory));
        if new && top {
            self.threads -= threads;
            self.memory -= memory;
            self.live -= memory;
        }
        self.note_share(t);
        let project = self.projects.entry(t.who.project.clone()).or_default();
        if !project_covered {
            project.total.charge(threads, memory);
        }
        if !checkout_covered {
            project
                .checkouts
                .entry(t.who.worktree.clone())
                .or_default()
                .charge(threads, memory);
        }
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

    /// A stricter cap from a competing checkout also applies to this snapshot of the project.
    pub(super) fn note_share(&mut self, t: &Ticket) {
        let project = self.projects.entry(t.who.project.clone()).or_default();
        project.total.cap = project.total.cap.strictest(t.cap);
        let local = project.checkouts.entry(t.who.worktree.clone()).or_default();
        local.cap = local.cap.strictest(t.checkout_cap);
    }

    /// Keeps the slots a starved run asks for, at its least threads, from the runs after it.
    pub(super) fn hold_slots(&mut self, t: &Ticket) {
        for (name, slot) in &t.ask.slots {
            let s = self.slots.entry(name.clone()).or_insert((0, i64::MAX));
            s.0 += i64::from(slot.taken(t.ask.threads_min));
            s.1 = s.1.min(i64::from(slot.capacity));
        }
    }
}

/// The CPU work outside fastgate's leases, in threads: what the whole machine kept busy over the
/// sampling window, less each lease's measured CPU. A lease with no measure takes nothing off, so
/// an idle one never hides outside load: its grant is held in the ledger anyway. It is a rate over
/// seconds, never the one-minute load average, which lags and would let a reserve be
/// overcommitted for a minute.
/// Whole threads busy outside fastgate, rounded to the nearest: an idle host's background
/// fraction (0.3 of a thread) must not hold back a run that asks for every thread, and a
/// fraction past one half is charged, so the error stays under half a thread either way.
fn others_threads(machine: &Machine, leases: &[Live]) -> i64 {
    let ours: f64 = leases
        .iter()
        .filter(|l| super::machine_charge(&l.lease.ticket, leases))
        .filter_map(|l| l.cpu_threads)
        .sum();
    (machine.busy_threads - ours).max(0.0).round() as i64
}

fn as_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
