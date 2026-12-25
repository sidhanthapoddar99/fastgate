//! The room left on the machine for new runs, and whether one ask fits in it.
//!
//! Two ledgers, and an ask must fit both:
//! - fastgate's own: what its leases hold against the budget the reserve leaves. Outside CPU
//!   past the reserve shrinks the thread budget, using the sampler's recent window.
//! - the live floor: available memory less every existing grant must cover the ask and the
//!   floor. The budget already excludes the reserve, which other programs may be using.
//!   Independent usage reads cannot credit a grant: the kernel may already have returned
//!   those bytes to available memory.

use super::{Live, Outside, Reason, charges::Charges, child::Children};
use crate::model::{Budget, Cap, LockMode, Machine, Registration, Ticket};
use fastgate_base::RunId;
use std::collections::BTreeMap;
use std::path::PathBuf;

mod grow;
mod lend;
mod shares;
pub use grow::{live_growth, live_loan, live_width};
pub use lend::{beside, even_part, lent_width, outside_threads};
pub use shares::{CpuShares, cpu_shares, saw};

#[derive(Debug, Clone)]
pub(super) struct Room {
    budget: Budget,
    cores: u32,
    other_threads: i64,
    cpu_window_ms: Option<u64>,
    available: u64,
    /// Threads left after fastgate's leases and the load outside it past the reserve.
    threads: i64,
    /// The load outside fastgate past the reserve, which `threads` already leaves out.
    over_threads: i64,
    memory: i64,
    /// Available memory now, less outstanding grants.
    live: i64,
    /// Available memory once every run and server of fastgate has ended. What other programs hold is
    /// no part of it.
    freed: i64,
    floor: i64,
    /// A run that runs alone and holds a lease, granted in this plan or before.
    alone: Option<Registration>,
    /// Whether any run holds a lease, granted in this plan or before.
    busy: bool,
    /// The memory pressure that holds new work back.
    stalls: Option<f64>,
    projects: BTreeMap<String, ProjectShare>,
    paid: Charges,
    children: Children,
    slots: BTreeMap<String, (i64, i64)>,
    locks: BTreeMap<String, (u32, bool)>,
    /// The build folders whose Cargo a run has now, or soon, with the run.
    building: BTreeMap<String, RunId>,
}

#[derive(Debug, Clone, Default)]
struct ProjectShare {
    total: Share,
    checkouts: BTreeMap<PathBuf, Share>,
}

#[derive(Debug, Clone, Default)]
struct Share {
    threads: i64,
    memory: Charges,
    cap: Cap,
}

impl Share {
    fn free(&self, cap: Cap, budget: &Budget, ticket: &Ticket) -> (i64, i64) {
        let cap = self.cap.strictest(cap).resolved(budget);
        (
            cap.threads
                .map_or(i64::MAX, |maximum| i64::from(maximum) - self.threads),
            cap.memory.map_or(i64::MAX, |maximum| {
                as_i64(maximum) - as_i64(self.memory.other(ticket))
            }),
        )
    }

    fn charge(&mut self, t: &Ticket, threads: i64, memory: u64) {
        self.threads += threads;
        self.memory.take(t, memory);
    }
}

impl Room {
    pub(super) fn new(budget: &Budget, machine: &Machine, leases: &[Live]) -> Self {
        let (held_threads, other_threads) = cpu_charges(machine, leases);
        let over_threads = (other_threads - i64::from(budget.reserve_threads)).max(0);
        let mut room = Self {
            budget: *budget,
            cores: machine.threads,
            other_threads,
            cpu_window_ms: machine.cpu_window_ms,
            available: machine.memory_available,
            threads: i64::from(budget.threads) - held_threads - over_threads,
            over_threads,
            memory: as_i64(budget.memory),
            live: as_i64(machine.memory_available),
            freed: as_i64(machine.memory_available),
            floor: as_i64(budget.floor),
            alone: None,
            busy: false,
            stalls: machine.stalls(),
            projects: BTreeMap::new(),
            paid: Charges::default(),
            children: Children::from_live(leases),
            slots: BTreeMap::new(),
            locks: BTreeMap::new(),
            building: BTreeMap::new(),
        };
        for l in leases {
            room.freed = room.freed.saturating_add(room.returned_by(l));
            let debit = room.take(&l.lease.ticket, l.charged_threads(), l.charged(), false);
            // What it holds is gone from the free memory already. The rest is still to come.
            room.live = room.live.saturating_add(debit.min(as_i64(l.held)));
        }
        room
    }

    /// The most of the machine's memory that the end of `l` gives back, beside the leases before it:
    /// what its programs hold, and the whole allowance of each server it pays for. Nobody measures
    /// a server, nor a run without a slice, so either may hold all it is charged for.
    fn returned_by(&self, l: &Live) -> i64 {
        let t = &l.lease.ticket;
        if !self.children.charges_machine(t) {
            return 0;
        }
        let servers = t.ask.external_minimum();
        let most = l
            .memory_now
            .map_or(l.charged(), |_| l.held.saturating_add(servers));
        as_i64(most.saturating_sub(self.paid.covered(t)))
    }

    /// What runs that wait together divide among themselves, before outside load.
    /// Newly planned runs take their full width until the sampler sees them.
    pub(super) fn unleased_threads(&self) -> u32 {
        u32::try_from((self.threads + self.over_threads).max(0)).unwrap_or(u32::MAX)
    }

    /// What keeps the cores busy, when `need` threads would be free but for the programs outside
    /// fastgate. `None` without a measured window, because the load is then only a guess.
    pub(super) fn outside(&self, need: u32) -> Option<Outside> {
        self.cpu_window_ms?;
        let need = i64::from(need);
        let runs = i64::from(self.budget.threads) - self.over_threads - self.threads;
        (self.threads < need && need <= self.threads + self.over_threads).then(|| Outside {
            cores: self.cores,
            others: self.other_threads.max(0) as u32,
            runs: runs.max(0) as u32,
        })
    }

    /// An idle lease's exit frees no more CPU. Without its own counter there is no
    /// evidence that waiting for it will give the next run a better width.
    pub(super) fn ending_threads(&self, live: &Live) -> u32 {
        let width = live.charged_threads();
        if covered(self.cpu_window_ms, live) {
            width.min(live.cpu_threads.unwrap_or_default().round() as u32)
        } else {
            width
        }
    }

    pub(super) fn budget_threads(&self) -> u32 {
        self.budget.threads
    }

    /// The most threads `t` could hold with nothing else running: its own most, the budget, the
    /// strictest caps on its project and checkout, and every per-thread slot it claims.
    pub(super) fn reachable(&self, t: &Ticket) -> u32 {
        let project = self.projects.get(&t.who.project);
        let checkout = project.and_then(|p| p.checkouts.get(&t.who.worktree));
        let cap = [project.map(|p| &p.total), checkout]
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
        if self.stalls.is_some() {
            return 0;
        }
        // Retained build files can outlive the grant. Only spare RAM above the reserve may
        // hold them, even when an ordinary job could start closer to the floor.
        let kept = self.floor.max(as_i64(self.budget.reserve_memory));
        self.memory.min(self.live.saturating_sub(kept)).max(0) as u64
    }

    /// A different waiter may have a tighter budget. Keep all existing debits and rebase the
    /// remaining resources onto its own policy plus every committed or projected grant's reserve.
    pub(super) fn set_budget(&mut self, next: Budget) {
        let previous = self.budget;
        let change = |old: u64, new: u64| as_i64(new) - as_i64(old);
        let delta = change(u64::from(previous.threads), u64::from(next.threads));
        let excess = (self.other_threads - i64::from(next.reserve_threads)).max(0);
        self.threads += delta + self.over_threads - excess;
        self.over_threads = excess;
        self.memory = self
            .memory
            .saturating_add(change(previous.memory, next.memory));
        self.floor = as_i64(next.floor);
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

    /// What `t` takes at least of the machine's free memory. `bound` is as in `settled`.
    pub(super) fn incremental(&self, t: &Ticket, bound: Option<u64>) -> u64 {
        self.settled(t, bound).saturating_sub(self.paid.covered(t))
    }

    pub(super) fn fits(&self, t: &Ticket, bound: Option<u64>) -> Result<u32, Reason> {
        if let Some(reason) = self.alone_blocks(t) {
            return Err(reason);
        }
        if t.ask.claims_only() {
            return self.claims_fit(t).map(|()| 0);
        }
        if t.ask.alone && self.busy {
            return Err(Reason::RunsAlone);
        }
        if let Some(full10) = self.stalls {
            let available = self.available;
            return Err(Reason::Pressure { full10, available });
        }
        // Even a warm job can use its full grant. A forecast cannot fund another grant.
        let need = self.incremental(t, bound);
        if self.live.saturating_sub(as_i64(need)) < self.floor {
            return Err(Reason::Floor {
                available: self.live.max(0) as u64,
                floor: self.floor as u64,
                need,
                machine_available: self.available,
                charged: as_i64(self.available).saturating_sub(self.live).max(0) as u64,
                reserve: self.budget.reserve_memory,
            });
        }
        // Less than none is free on a machine with more to do than it has cores. What needs no thread
        // does not wait for one.
        let (threads, memory) = (self.threads.max(0), self.memory);
        if threads < i64::from(t.ask.threads_min) {
            return Err(Reason::Threads {
                need: t.ask.threads_min,
                free: threads as u32,
                outside: self.outside(t.ask.threads_min),
            });
        }
        if memory < as_i64(need) {
            return Err(Reason::Memory {
                need,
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

    /// Whether the threads and the memory for `t` can be free at all: all that fastgate's own runs
    /// take comes back, and what other programs hold does not.
    pub(super) fn attainable(&self, t: &Ticket) -> bool {
        let memory = as_i64(self.budget.memory).min(self.freed.saturating_sub(self.floor));
        self.budget.threads >= t.ask.threads_min && memory >= as_i64(grow::least(t, memory))
    }

    /// The threads `t`'s project's share leaves it, unbounded without a cap, or why the share
    /// stops it.
    pub(super) fn share_fits(&self, t: &Ticket) -> Result<i64, Reason> {
        let project = self.projects.get(&t.who.project);
        let checkout = project.and_then(|p| p.checkouts.get(&t.who.worktree));
        let empty = Share::default();
        let (project_threads, project_memory) =
            project
                .map(|p| &p.total)
                .unwrap_or(&empty)
                .free(t.cap, &self.budget, t);
        let (local_threads, local_memory) =
            checkout
                .unwrap_or(&empty)
                .free(t.checkout_cap, &self.budget, t);
        let credit = self.children.share_credit(t);
        let (threads, memory) = (
            project_threads
                .saturating_add(i64::from(credit.project.0))
                .min(local_threads.saturating_add(i64::from(credit.checkout.0)))
                .max(0),
            project_memory
                .saturating_add(as_i64(credit.project.1))
                .min(local_memory.saturating_add(as_i64(credit.checkout.1))),
        );
        if threads < i64::from(t.ask.threads_min) {
            return Err(Reason::ShareThreads {
                need: t.ask.threads_min,
                free: threads as u32,
            });
        }
        if memory < as_i64(t.ask.memory) {
            return Err(Reason::ShareMemory {
                checkout: local_memory.saturating_add(as_i64(credit.checkout.1))
                    < as_i64(t.ask.memory),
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
        let builds = t.builds.as_ref();
        match builds.and_then(|it| self.building.get(&it.folder)) {
            Some(run) => Err(Reason::Builds { run: run.clone() }),
            None => Ok(()),
        }
    }

    /// Plans as if each run had a build folder of its own. A run that waits for another one's build
    /// starts soon after it, so the threads that both share are divided between them.
    pub(super) fn builds_apart(&mut self) {
        self.building.clear();
    }

    /// Takes a grant out of the room, and says how much of the machine's memory that is. Existing CPU
    /// grants were counted at construction.
    pub(super) fn take(&mut self, t: &Ticket, threads: u32, memory: u64, new: bool) -> i64 {
        self.busy |= !t.ask.claims_only();
        let top = self.children.charges_machine(t);
        if t.ask.alone && top {
            self.alone = Some(t.registration());
        }
        let (project_covered, checkout_covered) = self.children.coverage(t);
        if new {
            self.children.take(t, threads, memory);
        }
        let threads = i64::from(threads);
        let mut debit = 0;
        if top {
            if new {
                self.threads -= threads;
            }
            debit = as_i64(self.paid.take(t, memory));
            self.memory = self.memory.saturating_sub(debit);
            self.live = self.live.saturating_sub(debit);
        }
        self.note_share(t);
        let project = self.projects.entry(t.who.project.clone()).or_default();
        if !project_covered {
            project.total.charge(t, threads, memory);
        }
        if !checkout_covered {
            project
                .checkouts
                .entry(t.who.worktree.clone())
                .or_default()
                .charge(t, threads, memory);
        }
        for (name, slot) in &t.ask.slots {
            let s = self.slots.entry(name.clone()).or_insert((0, i64::MAX));
            s.0 += i64::from(slot.taken(threads as u32));
            s.1 = s.1.min(i64::from(slot.capacity));
        }
        if let Some(builds) = &t.builds {
            let builder = self.building.entry(builds.folder.clone());
            builder.or_insert_with(|| t.run.clone());
        }
        for (name, mode) in &t.ask.locks {
            let l = self.locks.entry(name.clone()).or_default();
            match mode {
                LockMode::Shared => l.0 += 1,
                LockMode::Exclusive => l.1 = true,
            }
        }
        debit
    }

    /// A stricter cap from a competing checkout also applies to this snapshot of the project.
    pub(super) fn note_share(&mut self, t: &Ticket) {
        let project = self.projects.entry(t.who.project.clone()).or_default();
        project.total.cap = project.total.cap.strictest(t.cap);
        let local = project.checkouts.entry(t.who.worktree.clone()).or_default();
        local.cap = local.cap.strictest(t.checkout_cap);
    }

    /// Keeps what a starved run asks for from the runs after it that count below the same limit of a
    /// gate or a project. Without such a limit it keeps nobody back.
    pub(super) fn hold_share(&mut self, t: &Ticket) {
        let project = self.projects.entry(t.who.project.clone()).or_default();
        let checkout = project.checkouts.entry(t.who.worktree.clone());
        for share in [&mut project.total, checkout.or_default()] {
            share.charge(t, i64::from(t.ask.threads_min), t.ask.memory);
        }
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

pub(super) fn covered(window_ms: Option<u64>, live: &Live) -> bool {
    window_ms.is_some_and(|window| live.can_share_cpu(window))
}

/// Split machine CPU into fastgate's charge and outside load, which can use the reserve.
/// With no host interval, keep the granted widths. Otherwise charge the host's measured
/// total once, plus only the part of new grants that has not shown up yet.
fn cpu_charges(machine: &Machine, leases: &[Live]) -> (i64, i64) {
    let window = machine.cpu_window_ms;
    let shares = cpu_shares(leases, window);
    let (busy, measured) = (machine.busy_threads, shares.measured);
    let outside = shares::outside_cores(machine, &shares).round() as i64;
    let held = if window.is_some() {
        // Round the total once. Several small fractions can add up to a whole thread.
        (busy.max(measured) + shares.starting).round() as i64 - outside
    } else {
        shares.granted as i64
    };
    (held, outside)
}

fn as_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}
