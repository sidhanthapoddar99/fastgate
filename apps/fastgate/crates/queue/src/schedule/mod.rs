//! The pure core of the queue: given the machine, the budget, the running leases and the waiting
//! tickets, which waiters start now and why each other one waits.
//!
//! Every waiting process runs [`plan`] on the same files under the admission lock, and starts only
//! when the plan grants its own ticket, so the queue keeps one order with no daemon to hold it.

mod child;
mod order;
mod outputs;
mod room;
mod speculative;
mod walk;

pub use order::starved;
pub use room::PRESSURE_STOP;

pub(crate) fn build_memory_room(
    budget: &crate::model::Budget,
    machine: &crate::machine::Machine,
    leases: &[Live],
) -> u64 {
    room::Room::new(budget, machine, leases).build_memory_room()
}

use crate::machine::Machine;
use crate::machine::cgroup::CgroupMemory;
use crate::model::{Ask, Budget, Cap, Class, Lease, Registration, RunId, Ticket};
use room::Room;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use walk::{Walk, spent_under};

/// A lease that is alive, with what its cgroup measures now when it names one.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub lease: Lease,
    pub memory_now: Option<u64>,
    /// Extra lanes charged to the parent while this lease's compiler runs.
    pub compiler_threads: u32,
    /// The CPU time its cgroup has used so far, in microseconds.
    pub cpu_usec: Option<u64>,
    /// The CPU it kept busy over the sampling window, in threads; `None` when it has no cgroup or
    /// was not sampled twice, and then its grant stands in for it.
    pub cpu_threads: Option<f64>,
    /// How long ago it was granted.
    pub age_ms: u64,
    /// The cgroup folder of its slice, when it has one.
    pub slice: Option<PathBuf>,
}

impl Live {
    pub(crate) fn charged_threads(&self) -> u32 {
        self.lease
            .grant
            .threads
            .saturating_add(self.compiler_threads)
    }

    /// What the lease counts for in fastgate's ledger: its grant, or more if it uses more.
    pub fn charged(&self) -> u64 {
        self.lease.grant.memory.max(self.memory_now.unwrap_or(0))
    }
}

/// A child whose exact parent is absent still occupies machine capacity.
pub(crate) fn machine_charge(ticket: &Ticket, live: &[Live]) -> bool {
    holding_parent(ticket, live).is_none()
}

/// The live lease whose grant holds `ticket`: its exact allocation parent, registered before it,
/// holding a lease that is more than claims. A run it holds is not charged to the machine again.
pub(crate) fn holding_parent<'a>(ticket: &Ticket, live: &'a [Live]) -> Option<&'a Live> {
    let parent = ticket.earlier_allocation_parent()?;
    live.iter().find(|lease| {
        !lease.lease.ticket.ask.claims_only() && lease.lease.ticket.registration() == *parent
    })
}

/// A waiting ticket, the hold on it if there is one, the limits of its bounds as read now, and its
/// project's last grant.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiter {
    pub ticket: Ticket,
    pub held: Option<HoldBy>,
    pub bounds: Vec<Bound>,
    /// When its project last got a grant here, 0 for never: of two projects with as many runs
    /// going, the one served longer ago goes first.
    pub served_ms: u64,
}

/// One cgroup that limits a waiter's memory, as read for this plan: its limit and use, or why it
/// could not be read. A bound that is gone is left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub dir: PathBuf,
    pub read: Result<CgroupMemory, String>,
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
    /// `fastgate queue hold` holds it, or its project.
    Held {
        by: HoldBy,
    },
    /// Memory pressure is at or above [`PRESSURE_STOP`].
    Pressure {
        full10: f64,
    },
    /// Recent stall and falling memory near the reserve hold a new start.
    MemoryTrend {
        available: u64,
        reserve: u64,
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
        /// The kernel's MemAvailable before charging live and earlier grants.
        machine_available: u64,
        charged: u64,
        reserve: u64,
    },
    /// A cgroup above the process that asked leaves less room than it needs, counting the runs
    /// already granted under it.
    Cgroup {
        dir: PathBuf,
        need: u64,
        room: u64,
        #[serde(skip)]
        limit: u64,
        #[serde(skip)]
        reserved: u64,
        #[serde(skip)]
        committed: u64,
    },
    /// A filesystem this run writes to is below its free-space floor.
    DiskFloor {
        path: PathBuf,
        available: u64,
        floor: u64,
    },
    /// No filesystem state can satisfy this floor.
    DiskImpossible {
        path: PathBuf,
        capacity: u64,
        floor: u64,
    },
    /// Its output filesystem cannot be identified or its free space could not be read.
    DiskUnknown {
        path: PathBuf,
        why: String,
    },
    /// More than one output path blocks this run.
    DiskPaths {
        reasons: Vec<Reason>,
    },
    /// A cgroup above the process that asked could not be read, so its room is unknown.
    Unprobed {
        why: String,
    },
    /// The registration whose own grant should fund this child is no longer available.
    ParentGrant {
        run: RunId,
    },
    /// Its project's share leaves fewer threads than it needs.
    ShareThreads {
        need: u32,
        free: u32,
    },
    /// Its project's share leaves less memory than it needs.
    ShareMemory {
        need: u64,
        free: u64,
    },
    Slot {
        name: String,
        need: u32,
        free: u32,
    },
    Lock {
        name: String,
    },
    /// A run that asked earlier waits for the same lock in a mode that conflicts, and nothing
    /// passes it on that lock.
    BehindLock {
        name: String,
        run: RunId,
    },
    /// An earlier run has waited past the bound for room every run shares, and nothing passes it
    /// outside the edit lane, nor takes a slot or lock it asks for.
    BehindStarved {
        run: RunId,
    },
    /// A landing gate waits for room every run shares, and nothing passes it outside the edit
    /// lane, nor takes a slot or lock it asks for.
    BehindLanding {
        run: RunId,
    },
    /// It runs alone, and other runs hold leases.
    RunsAlone,
    /// A run that runs alone holds a lease, and nothing starts beside it.
    BehindAlone {
        run: RunId,
    },
    /// A live lease cannot be read, so the room it holds is unknown and nothing starts.
    Damaged {
        run: String,
    },
    /// The run's process has not checked the queue for a while: it is stopped or stuck. It keeps
    /// its place, and the plan keeps no room for it until it checks again.
    Stalled,
    /// Optional work needs an idle foreground queue and one free speculative slot.
    SpeculativeBusy,
    /// A speculative scope must be empty before its foreground replacement starts.
    SpeculativeRetiring {
        run: RunId,
    },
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
        self.wait_for(reason, |_| true);
    }

    pub(crate) fn wait_for(&mut self, reason: &Reason, selected: impl Fn(&RunId) -> bool) {
        let mut place = 0;
        for (run, v) in &mut self.entries {
            match v {
                Verdict::Granted { .. } if selected(run) => {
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
                _ => {}
            }
        }
    }
}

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

fn nested_claim(ticket: &Ticket) -> bool {
    ticket.parent.is_some()
}

/// A conflict that would remain after every live grant drains. Held or stalled tickets do not
/// publish a cap into the runnable plan.
pub(crate) fn pending_share_conflict(
    ticket: &Ticket,
    budget: &Budget,
    machine: &Machine,
    waiters: &[Waiter],
) -> Option<Reason> {
    let mut room = Room::new(budget, machine, &[]);
    for waiter in waiters.iter().filter(|waiter| waiter.held.is_none()) {
        room.note_share(&waiter.ticket);
    }
    room.share_fits(ticket).err()
}

/// The plan for these waiters on this machine now.
pub fn plan(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    now_ms: u64,
) -> Plan {
    plan_with_outputs(budget, machine, leases, waiters, now_ms, &[])
}

pub(crate) fn plan_with_outputs(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    now_ms: u64,
    output_debits: &[crate::store::OutputDebit],
) -> Plan {
    plan_with_child_rooms(
        budget,
        machine,
        leases,
        waiters,
        now_ms,
        output_debits,
        &BTreeMap::new(),
    )
}

pub(crate) fn plan_with_child_rooms(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    now_ms: u64,
    output_debits: &[crate::store::OutputDebit],
    child_rooms: &BTreeMap<Registration, Result<u64, String>>,
) -> Plan {
    let mut order = order::order(
        waiters,
        &per_project(leases),
        now_ms,
        budget.starve_after_ms,
    );
    let mut speculation = speculative::Policy::new(machine, leases, waiters);
    let mut room = Room::new(budget, machine, leases);
    let mut outputs = outputs::OutputRoom::charge(&mut room, output_debits);
    if !output_debits.is_empty() {
        order.sort_by_key(|&index| !outputs.can_drain(&waiters[index]));
    }
    for waiter in waiters.iter().filter(|w| w.held.is_none()) {
        room.note_share(&waiter.ticket);
    }
    let mut kept: Vec<_> = leases.iter().filter_map(|l| l.lease.kept).collect();
    let mut claims: BTreeMap<Registration, Vec<Ask>> = BTreeMap::new();
    let spent = spent_under(leases, waiters);
    let mut walk = Walk {
        room,
        ahead: None,
        spent,
        claims: walk::claims(waiters),
        child_rooms,
    };
    let (mut entries, mut held) = (Vec::new(), Vec::new());
    let mut place = 0;
    for (position, &i) in order.iter().enumerate() {
        let w = &waiters[i];
        if let Some(by) = w.held {
            let reason = Reason::Held { by };
            held.push((w.ticket.run.clone(), Verdict::Waits { reason, place: 0 }));
            continue;
        }
        place += 1;
        if let Some(reason) = speculation.hold(&w.ticket) {
            entries.push((w.ticket.run.clone(), Verdict::Waits { reason, place }));
            continue;
        }
        let policy = w.ticket.policy;
        let candidate = policy
            .map_or(*budget, |p| p.budget(machine))
            .strictest(&kept);
        walk.room.set_budget(candidate);
        let mut adjusted;
        let w = match w
            .ticket
            .supplemental_parent()
            .and_then(|parent| claims.get(parent))
        {
            Some(previous) => {
                adjusted = w.clone();
                let ask =
                    crate::admit::uncovered(&previous.iter().collect::<Vec<_>>(), &w.ticket.ask, 0);
                match ask {
                    Ok(ask) => adjusted.ticket.ask = ask,
                    Err(e) => {
                        let reason = Reason::Unprobed { why: e.to_string() };
                        entries.push((w.ticket.run.clone(), Verdict::Waits { reason, place }));
                        continue;
                    }
                }
                &adjusted
            }
            None => w,
        };
        let starved = order::starved(&w.ticket, now_ms, candidate.starve_after_ms);
        let edits = order[position..]
            .iter()
            .map(|&index| &waiters[index])
            .filter(|edit| edit.held.is_none() && edit.ticket.who.class == Class::Edit)
            .map(|edit| {
                let policy = edit.ticket.policy.map_or(*budget, |p| p.budget(machine));
                (edit, policy.strictest(&kept))
            });
        walk.share_edit_lane(w, starved, edits);
        let verdict = outputs.decide(&mut walk, w, starved, place);
        speculation.observe(&w.ticket, &verdict);
        if matches!(verdict, Verdict::Granted { .. })
            && w.ticket.parent.is_none()
            && !w.ticket.ask.claims_only()
            && let Some(p) = policy
        {
            kept.push(p.kept);
        }
        if matches!(verdict, Verdict::Granted { .. })
            && let Some(parent) = w.ticket.supplemental_parent()
        {
            claims
                .entry(parent.clone())
                .or_default()
                .push(w.ticket.ask.clone());
        }
        entries.push((w.ticket.run.clone(), verdict));
    }
    entries.append(&mut held);
    Plan { entries }
}

pub(crate) fn compiler_room(
    budget: &Budget,
    machine: &Machine,
    live: &[Live],
    output_debits: &[crate::store::OutputDebit],
    child: &Ticket,
    extra: u32,
) -> u32 {
    if extra == 0 || !child.ask.slots.is_empty() || !child.ask.locks.is_empty() {
        return 0;
    }
    let Some(parent) = child.allocation_parent() else {
        return 0;
    };
    let mut room = Room::new(budget, machine, live);
    outputs::OutputRoom::charge(&mut room, output_debits);
    let mut request = child.clone();
    request.ask.threads_min = 1;
    request.ask.threads_max = extra;
    request.ask.memory = 0;
    room.fit_child(&request, parent, u64::MAX).unwrap_or(0)
}

/// The most threads and memory a run of `class` under `cap` could ever be granted here, with
/// nothing else running.
pub fn most(budget: &Budget, machine: &Machine, class: Class, cap: Cap) -> (u32, u64) {
    let (mut threads, mut memory) = (budget.threads, budget.memory);
    if class != Class::Edit {
        threads = threads.saturating_sub(budget.lane_threads);
        memory = memory.saturating_sub(budget.lane_memory);
    }
    let cap = cap.resolved(budget);
    threads = cap.threads.map_or(threads, |c| c.min(threads));
    memory = cap.memory.map_or(memory, |c| c.min(memory));
    let kept = budget.floor.max(budget.reserve_memory);
    (
        threads,
        memory.min(machine.memory_total.saturating_sub(kept)),
    )
}

/// Why `t` could never start on this machine, whatever else runs, or `None` when it can.
pub fn never_fits(budget: &Budget, machine: &Machine, t: &Ticket) -> Option<String> {
    let ask = &t.ask;
    let (threads, memory) = most(
        budget,
        machine,
        t.who.class,
        t.cap.strictest(t.checkout_cap),
    );
    if ask.threads_min > threads {
        return Some(format!(
            "it needs at least {} threads, and fastgate may hold at most {threads} for it",
            ask.threads_min
        ));
    }
    if ask.memory > memory {
        return Some(format!(
            "it needs {}, and fastgate may hold at most {} for it",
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
