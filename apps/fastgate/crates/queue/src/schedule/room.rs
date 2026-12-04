//! The room left on the machine for new runs, and whether one ask fits in it.
//!
//! Two ledgers, and an ask must fit both:
//! - fastgate's own: what its leases hold against the budget the reserve leaves. Outside CPU
//!   past the reserve shrinks the thread budget, using the sampler's recent window.
//! - the live floor: available memory now, less every existing grant, must stay at or above
//!   the floor and the memory reserve after the ask. Independent usage reads cannot credit a
//!   grant: the kernel may already have returned those bytes to available memory.

use super::{Live, Reason, child::Children};
use crate::machine::Machine;
use crate::model::{Budget, Cap, Class, LockMode, Registration, Ticket};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Memory pressure, as `full avg10`, at or above which nothing new starts: a tenth of the time,
/// every task on the machine stalled on memory.
pub const PRESSURE_STOP: f64 = 10.0;

#[derive(Debug, Clone)]
pub struct Room {
    budget: Budget,
    other_threads: i64,
    available: u64,
    /// Threads left after fastgate's leases and the load outside it past the reserve.
    threads: i64,
    /// Threads left after fastgate's leases alone.
    ledger_threads: i64,
    memory: i64,
    /// Available memory now, less outstanding grants.
    live: i64,
    floor: i64,
    lane_threads: i64,
    /// The whole lane, of which one edit run takes at most half while another edit run waits.
    lane_total: i64,
    /// Edit runs waiting in this plan, held ones left out.
    edit_waiting: usize,
    /// Of those, the ones that can work in half the lane.
    edit_narrow: usize,
    lane_memory: i64,
    /// A run that runs alone and holds a lease, granted in this plan or before.
    alone: Option<Registration>,
    /// Whether any run holds a lease, granted in this plan or before.
    busy: bool,
    /// The whole budget and its lane, with nothing held: the most room a run could ever find.
    whole: (i64, i64, i64, i64),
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
    pub fn new(budget: &Budget, machine: &Machine, leases: &[Live]) -> Self {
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
            ledger_threads: i64::from(budget.threads) - held_threads,
            memory: as_i64(budget.memory) - held_memory,
            live: as_i64(machine.memory_available) - held_memory,
            floor: as_i64(budget.floor.max(budget.reserve_memory)),
            lane_threads: i64::from(budget.lane_threads),
            lane_total: i64::from(budget.lane_threads),
            edit_waiting: 0,
            edit_narrow: 0,
            lane_memory: as_i64(budget.lane_memory),
            alone: None,
            busy: false,
            whole: (
                i64::from(budget.threads),
                as_i64(budget.memory),
                i64::from(budget.lane_threads),
                as_i64(budget.lane_memory),
            ),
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

    /// Positive adjustments reserve room, and negative ones transfer it into a reader.
    pub(super) fn output_room(
        &mut self,
        debit: &crate::store::OutputDebit,
        threads: i64,
        memory: i64,
    ) {
        let (project_covered, checkout_covered) = self
            .children
            .output_room(debit, threads, memory)
            .unwrap_or_else(|| {
                self.threads = self.threads.saturating_sub(threads);
                self.ledger_threads = self.ledger_threads.saturating_sub(threads);
                self.memory = self.memory.saturating_sub(memory);
                self.live = self.live.saturating_sub(memory);
                (false, false)
            });
        let project = self.projects.entry(debit.project.clone()).or_default();
        if !project_covered {
            project.total.charge(threads, memory);
        }
        if !checkout_covered {
            project
                .checkouts
                .entry(debit.checkout.clone())
                .or_default()
                .charge(threads, memory);
        }
    }

    pub(super) fn build_memory_room(&self) -> u64 {
        if self.pressure.is_some_and(|value| value >= PRESSURE_STOP) {
            return 0;
        }
        self.memory.min(self.live.saturating_sub(self.floor)).max(0) as u64
    }

    /// A different waiter may have a tighter budget. Keep all existing debits and rebase the
    /// remaining resources onto its own policy plus every committed or projected grant's reserve.
    pub fn set_budget(&mut self, next: Budget) {
        let previous = self.budget;
        let change = |old: u64, new: u64| as_i64(new) - as_i64(old);
        let delta = change(u64::from(previous.threads), u64::from(next.threads));
        let excess = |b: Budget| (self.other_threads - i64::from(b.reserve_threads)).max(0);
        self.threads += delta + excess(previous) - excess(next);
        self.ledger_threads += delta;
        self.memory = self
            .memory
            .saturating_add(change(previous.memory, next.memory));
        self.floor = as_i64(next.floor.max(next.reserve_memory));
        self.lane_threads += change(
            u64::from(previous.lane_threads),
            u64::from(next.lane_threads),
        );
        self.lane_memory = self
            .lane_memory
            .saturating_add(change(previous.lane_memory, next.lane_memory));
        self.lane_total = i64::from(next.lane_threads);
        self.whole = (
            i64::from(next.threads),
            as_i64(next.memory),
            i64::from(next.lane_threads),
            as_i64(next.lane_memory),
        );
        self.budget = next;
    }

    /// Sets the edit runs that wait in this plan, held ones left out.
    pub fn set_edit_waiting<'a>(&mut self, edits: impl Iterator<Item = &'a Ticket>) {
        let half = self.half_lane();
        let (mut n, mut narrow) = (0, 0);
        for t in edits {
            n += 1;
            narrow += usize::from(i64::from(t.ask.threads_min) <= half);
        }
        (self.edit_waiting, self.edit_narrow) = (n, narrow);
    }

    /// Half the whole lane, rounded up, and at least a thread.
    fn half_lane(&self) -> i64 {
        ((self.lane_total + 1) / 2).max(1)
    }

    /// The threads `t` gets, or why it waits. The floor is checked first, because below it
    /// nothing starts whatever the ledger says.
    pub fn fits(&self, t: &Ticket) -> Result<u32, Reason> {
        self.fit(t, true)
    }

    pub fn fits_before_sharing(&self, t: &Ticket) -> Result<u32, Reason> {
        self.fit(t, false)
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

    fn fit(&self, t: &Ticket, share_lane: bool) -> Result<u32, Reason> {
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
        let need = as_i64(t.ask.memory);
        if self.live - need < self.floor {
            return Err(Reason::Floor {
                available: self.live.max(0) as u64,
                floor: self.floor as u64,
                need: t.ask.memory,
                machine_available: self.available,
                charged: as_i64(self.available).saturating_sub(self.live).max(0) as u64,
                reserve: self.budget.reserve_memory,
            });
        }
        let (threads, memory) = self.free_for(t, share_lane);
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
    pub fn could_start_freed(&self, t: &Ticket) -> bool {
        let min = i64::from(t.ask.threads_min);
        self.attainable(t)
            && self.share_fits(t).is_ok_and(|n| n >= min)
            && self
                .slot_threads(t, i64::from(t.ask.threads_max))
                .is_ok_and(|n| n >= min)
            && self.claims_fit(t).is_ok()
    }

    pub fn attainable(&self, t: &Ticket) -> bool {
        let (threads, memory, lane_threads, lane_memory) = self.whole;
        let (threads, memory) = match t.who.class {
            Class::Edit => (threads, memory),
            Class::Suite | Class::Speculative => (threads - lane_threads, memory - lane_memory),
        };
        threads >= i64::from(t.ask.threads_min)
            && memory >= as_i64(t.ask.memory)
            && self.available.saturating_sub(self.floor as u64) >= t.ask.memory
    }

    /// The threads and memory `t` may take of the room every run shares: the room, less the free
    /// edit lane for a suite. Load outside fastgate shrinks a suite's threads, but not the edit
    /// lane's: one more test on a busy machine costs little, and the edit loop must never starve.
    /// Memory has no such exception.
    fn free_for(&self, t: &Ticket, share_lane: bool) -> (i64, i64) {
        match t.who.class {
            Class::Edit => (self.edit_threads(t, share_lane), self.memory),
            Class::Suite | Class::Speculative => (
                self.threads - self.lane_threads.max(0),
                self.memory - self.lane_memory.max(0),
            ),
        }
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

    /// The threads an edit run may take: the room outside the lane and the free lane, which load
    /// outside fastgate does not shrink. While another edit run waits, one takes at most half the
    /// lane, so a wide edit run cannot hold up every one-test run behind it.
    fn edit_threads(&self, t: &Ticket, share_lane: bool) -> i64 {
        let lane = self.ledger_threads.min(self.lane_threads);
        let all = self.threads.max(lane);
        if !share_lane || self.edit_waiting <= 1 {
            return all;
        }
        let outside_lane = (self.threads - self.lane_threads.max(0)).max(0);
        let shared = all.min(outside_lane + lane.min(self.half_lane()));
        // Half the lane is kept for an edit run that can work in it. When none waits, one that
        // cannot may take all of it, so two such runs never both wait beside a free lane.
        match shared < i64::from(t.ask.threads_min) && self.edit_narrow == 0 {
            true => all,
            false => shared,
        }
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

    pub fn slots_can_share(&self, a: &Ticket, b: &Ticket) -> bool {
        a.ask.slots.iter().all(|(name, first)| {
            let Some(second) = b.ask.slots.get(name) else {
                return true;
            };
            let required = i64::from(first.taken(a.ask.threads_min))
                + i64::from(second.taken(b.ask.threads_min));
            required
                <= self
                    .slot_free(name, first)
                    .min(self.slot_free(name, second))
        })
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
    pub fn take(&mut self, t: &Ticket, threads: u32, memory: u64, new: bool) {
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
            self.ledger_threads -= threads;
            self.memory -= memory;
            self.live -= memory;
        }
        if top && t.who.class == Class::Edit {
            self.lane_threads -= threads;
            self.lane_memory -= memory;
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

/// The CPU work outside fastgate's leases, in threads: what the whole machine kept busy over the
/// sampling window, less each lease's measured CPU. A lease with no measure takes nothing off, so
/// an idle one never hides outside load: its grant is held in the ledger anyway. It is a rate over
/// seconds, never the one-minute load average, which lags and would let a reserve be
/// overcommitted for a minute.
fn others_threads(machine: &Machine, leases: &[Live]) -> i64 {
    let ours: f64 = leases
        .iter()
        .filter(|l| super::machine_charge(&l.lease.ticket, leases))
        .filter_map(|l| l.cpu_threads)
        .sum();
    (machine.busy_threads - ours).max(0.0).ceil() as i64
}

fn as_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
