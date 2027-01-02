//! The pure core of the queue: given the machine, the budget, the running leases and the waiting
//! tickets, which waiters start now and why each other one waits.
//!
//! Every waiting process runs [`plan`] on the same files under the admission lock, and starts only
//! when the plan grants its own ticket, so the queue keeps one order with no daemon to hold it.

mod capacity;
mod charges;
pub use charges::detail::MemoryWait;
mod child;
mod floor;
pub use floor::{SETTLE_MOST_MS, expected};
mod order;
mod room;
pub mod share;
mod walk;

pub use capacity::{most, never_fits};

/// The memory a RAM build may take now: the room the budget and the floor leave, or none under
/// memory pressure.
pub fn build_memory_room(
    budget: &crate::model::Budget,
    machine: &crate::model::Machine,
    leases: &[Live],
) -> u64 {
    room::Room::new(budget, machine, leases).build_memory_room()
}

use crate::model::{Ask, Budget, CgroupMemory, Lease, Machine, Registration, Ticket};
use fastgate_base::RunId;
use room::Room;
pub use room::{
    CpuShares, Reach, Spare, beside, cpu_shares, even_part, lent_width, live_growth, live_loan,
    live_width, outside_threads, reach, saw, spare,
};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use walk::{Pass, Walk, spent_under};

/// A lease that is alive, with what its cgroup measures now when it names one.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub lease: Lease,
    pub memory_now: Option<u64>,
    /// What its programs held all the while the machine's free memory was read, without their file
    /// cache. That reading leaves it out already, so it does not count against it again. 0 when it
    /// was not measured, or when the run ended or gave it back meanwhile.
    pub held: u64,
    /// What the enclosing limits already count of its slice, excluding clean inactive files.
    /// Zero as for `held`, and where nothing is limited.
    pub in_limits: u64,
    /// The memory it was promised while its limit is still the old one. It counts at once, and nobody
    /// may use it before the limit is up.
    pub promised: Option<u64>,
    /// A registered reduction of the CPU charge, independent of the original grant.
    pub remaining_threads: Option<u32>,
    /// The CPU it kept busy over the sampling window, in threads; `None` when it has no cgroup or
    /// was not sampled twice, and then its grant stands in for it.
    pub cpu_threads: Option<f64>,
    /// The CPU time that its slice has used since it started, in microseconds, when it has one.
    pub cpu_us: Option<u64>,
    /// How long ago it was granted.
    pub age_ms: u64,
    /// How long ago it last took more threads, when it did.
    pub grown_ms: Option<u64>,
    /// The boot clock when it gave threads back, when that was the last change of its width.
    pub narrowed_at_ms: Option<u64>,
    /// The cgroup folder of its slice, when it has one.
    pub slice: Option<PathBuf>,
}

impl Live {
    /// How long it has had the threads it has now.
    pub fn had_ms(&self) -> u64 {
        self.grown_ms.unwrap_or(u64::MAX).min(self.age_ms)
    }

    /// Only a lease that had its threads for a whole window can lend idle CPU. Give
    /// freshly launched work at least one second to start its workers.
    pub fn can_share_cpu(&self, window_ms: u64) -> bool {
        self.had_ms() >= window_ms.max(1_000) && self.charged_threads() > 0
    }

    /// Charge the full width to project caps and children. Only the CPU
    /// ledger is local to the caller's set of cores.
    fn common_threads(&self) -> u32 {
        self.lease.ticket.on_common(self.charged_threads())
    }

    pub fn charged_threads(&self) -> u32 {
        let grant = self.lease.grant.threads;
        self.remaining_threads
            .filter(|&n| n > 0 && n < grant)
            .unwrap_or(grant)
    }

    /// The part of the measured use of the cgroup at `dir` that is this run's own.
    fn used_inside(&self, dir: &Path) -> u64 {
        if self.is_inside(dir) {
            self.in_limits
        } else {
            0
        }
    }

    /// Whether its grant counts against this cgroup through the ticket or the slice.
    fn charged_under(&self, dir: &Path) -> bool {
        self.lease.ticket.bounds.iter().any(|d| d == dir) || self.is_inside(dir)
    }

    fn is_inside(&self, dir: &Path) -> bool {
        self.slice.as_ref().is_some_and(|s| s.starts_with(dir))
    }

    /// What the lease counts for in fastgate's ledger: its grant, or more if it uses more.
    pub fn charged(&self) -> u64 {
        let held = self.lease.grant.memory.max(self.promised.unwrap_or(0));
        held.max(
            self.memory_now
                .unwrap_or(0)
                .saturating_add(self.lease.ticket.ask.external_minimum()),
        )
    }
}

/// A child whose exact parent is absent still occupies machine capacity.
pub fn machine_charge(ticket: &Ticket, live: &[Live]) -> bool {
    holding_parent(ticket, live).is_none()
}

/// The live lease whose grant holds `ticket`: its exact allocation parent, registered before it,
/// holding a lease that is more than claims. A run it holds is not charged to the machine again.
pub fn holding_parent<'a>(ticket: &Ticket, live: &'a [Live]) -> Option<&'a Live> {
    let parent = ticket.earlier_allocation_parent()?;
    live.iter().find(|lease| {
        !lease.lease.ticket.ask.claims_only() && lease.lease.ticket.registration() == *parent
    })
}

/// A waiting ticket and its measured cgroup bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiter {
    pub ticket: Ticket,
    pub bounds: Vec<Bound>,
    pub patience: Patience,
}

/// How long a waiter still waits for a better width than the one it is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patience {
    /// It starts now or leaves, so it takes the width it is offered.
    None,
    /// The run that plans has waited this long for its floor in all, while the queue offered it
    /// fewer threads. A wait for the first thread, or for a run that ends soon, is no part of it: on
    /// a full machine that wait alone would use it up, and the run would start on the first thread
    /// that comes free.
    Since(u64),
    /// Another process's run. Only its own process knows how long it was offered a thread, and
    /// that process starts it once its patience ends. By the time it has been in the queue for as
    /// long as that patience lasts, it may start at its next look, so from then on the runs behind
    /// it leave it what it is offered. Otherwise one younger run after another could take that
    /// first. It never keeps anything from a run ahead of it, so no two runs hold each other.
    Its,
}

/// One cgroup that limits a waiter's memory, as read for this plan: its limit and use, or why it
/// could not be read. A bound that is gone is left out.
#[derive(Debug, Clone, PartialEq)]
pub struct Bound {
    pub dir: PathBuf,
    pub read: Result<CgroupMemory, String>,
}

/// What keeps the cores busy when other programs take threads that fastgate's runs could have, as the
/// plan that made a run wait counted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Outside {
    /// The machine's cores.
    pub cores: u32,
    /// Those that programs outside fastgate keep busy.
    pub others: u32,
    /// Those that fastgate's runs take, with what the runs that just started may still use.
    pub runs: u32,
}

/// Why a run waits.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reason {
    /// Memory pressure on a machine that is short of memory, by [`Machine::stalls`].
    Pressure {
        full10: f64,
        available: u64,
    },
    Threads {
        need: u32,
        free: u32,
        /// Set when it could start but for the programs outside fastgate.
        #[serde(skip_serializing_if = "Option::is_none")]
        outside: Option<Outside>,
    },
    /// It could start on the `free` threads, but keeps that width for as long as it runs. So it
    /// waits a moment for `need` of them, then starts on what is free.
    Narrow {
        need: u32,
        free: u32,
        /// The longest it still waits for them.
        within_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        outside: Option<Outside>,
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
        /// What those may still take of it: their grants, less what their programs hold already.
        charged: u64,
        reserve: u64,
    },
    /// A cgroup above the process that asked leaves less room than it needs, counting the runs
    /// already granted under it.
    Cgroup {
        dir: PathBuf,
        need: u64,
        room: u64,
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
    /// The limit of its gate leaves fewer threads than it needs.
    ShareThreads {
        need: u32,
        free: u32,
    },
    /// The limit of its gate leaves less memory than it needs.
    ShareMemory {
        need: u64,
        free: u64,
        #[serde(skip)]
        checkout: bool,
    },
    Slot {
        name: String,
        need: u32,
        free: u32,
    },
    /// Every build lane of its project is busy, so it has not joined the queue yet.
    Lane {
        /// The lane that has been busy longest, the run in it, and how long that run has had it.
        lane: u32,
        run: String,
        held_ms: u64,
        /// The longest this run waits for a lane in all.
        longest_ms: u64,
    },
    /// Another run of its checkout has not ended its first build, and both build in one folder, which
    /// Cargo lets one of them use at a time.
    Builds {
        run: RunId,
    },
    /// An older waiter needs shared room, so younger runs wait while that room frees up.
    BehindStarved {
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
}

/// What the plan says about one waiter.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "verdict", rename_all = "kebab-case")]
pub enum Verdict {
    Granted {
        #[serde(skip)]
        start: Option<crate::model::Start>,
        /// The binding budget after live leases and earlier grants in this plan.
        #[serde(skip)]
        reserve: crate::model::Kept,
        /// What the same suite would get alone, when that is more.
        #[serde(skip)]
        unsplit: Option<u64>,
        threads: u32,
        memory: u64,
    },
    /// `place` counts from 1 among the waiting runs.
    Waits { reason: Reason, place: usize },
}

/// Each waiter's verdict in planning order.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub entries: Vec<(RunId, Verdict)>,
    /// Minimum host headroom over the live floor after any grant in this plan.
    #[serde(skip)]
    pub above_floor: u64,
    /// The same point in time the plan used for expiring asks.
    #[serde(skip)]
    pub boot_ms: u64,
    /// Memory already set aside for a waiter whose width is still settling.
    #[serde(skip)]
    pub early: BTreeMap<RunId, u64>,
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
                _ => {}
            }
        }
    }
}

fn nested_claim(ticket: &Ticket) -> bool {
    ticket.parent.is_some()
}

/// A conflict that would remain after every live grant drains. Stalled tickets are kept
/// outside the runnable plan.
pub fn pending_share_conflict(
    ticket: &Ticket,
    budget: &Budget,
    machine: &Machine,
    waiters: &[Waiter],
) -> Option<Reason> {
    let mut room = Room::new(budget, machine, &[]);
    for waiter in waiters {
        room.note_share(&waiter.ticket);
    }
    room.share_fits(ticket).err()
}

/// The plan for these waiters on this machine at `boot_ms`, in milliseconds since boot.
pub fn plan(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    boot_ms: u64,
) -> Plan {
    plan_with_child_rooms(budget, machine, leases, waiters, boot_ms, &BTreeMap::new())
}

/// The plan as [`plan`] makes it, with the room each enclosing registration has left for the
/// children it funds, or why that room could not be read.
pub fn plan_with_child_rooms(
    budget: &Budget,
    machine: &Machine,
    leases: &[Live],
    waiters: &[Waiter],
    boot_ms: u64,
    child_rooms: &BTreeMap<Registration, Result<u64, String>>,
) -> Plan {
    let order = order::order(waiters, boot_ms);
    let mut room = Room::new(budget, machine, leases);
    for waiter in waiters {
        room.note_share(&waiter.ticket);
    }
    let mut kept: Vec<_> = leases.iter().filter_map(|l| l.lease.kept).collect();
    let mut claims: BTreeMap<Registration, Vec<Ask>> = BTreeMap::new();
    let spent = spent_under(leases, waiters);
    let mut walk = Walk {
        room,
        planned: Vec::new(),
        ahead: None,
        ahead_below: BTreeMap::new(),
        passing: false,
        starts_first: false,
        early: BTreeMap::new(),
        spent,
        child_rooms,
    };
    let mut entries = Vec::new();
    let mut above_floor = u64::MAX;
    for (at, &i) in order.iter().enumerate() {
        let w = &waiters[i];
        let place = at + 1;
        let policy = w.ticket.policy;
        let own = policy.budget(machine).strictest(&kept);
        let shared = policy.shared.unwrap_or(policy.kept);
        let protected = if policy.shared.is_some() {
            crate::model::WaitingPolicy {
                kept: shared,
                ..policy
            }
            .budget(machine)
            .strictest(&kept)
            .kept()
        } else {
            own.kept()
        };
        walk.room.set_budget(own);
        let mut adjusted;
        let w = match w
            .ticket
            .supplemental_parent()
            .and_then(|parent| claims.get(parent))
        {
            Some(previous) => {
                adjusted = w.clone();
                let previous: Vec<_> = previous.iter().collect();
                let ask = crate::claim::uncovered(&previous, &w.ticket.ask);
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
        let behind = order[at + 1..].iter().map(|&i| &waiters[i]);
        let pass = Pass {
            reserve: own.kept(),
            starved: order::starved(&w.ticket, boot_ms),
            waited_ms: boot_ms.saturating_sub(w.ticket.registered_tick),
            place,
            leases,
            behind: behind
                .map(|w| (w, w.ticket.policy.budget(machine).strictest([&protected])))
                .collect(),
        };
        let verdict = walk.decide(w, &pass);
        if let Verdict::Granted {
            threads, memory, ..
        } = verdict
        {
            above_floor = above_floor.min(walk.room.above_floor());
            if w.ticket.parent.is_none()
                && threads > 0
                && let Some(ms) = share::usual(&w.ticket, threads)
            {
                let bytes = memory.saturating_sub(w.ticket.ask.external_minimum());
                walk.planned.push((&waiters[i], threads, bytes, ms));
            }
        }
        // One that may start before the runs behind it brings its reserve along, as a granted one.
        if (matches!(verdict, Verdict::Granted { .. }) || std::mem::take(&mut walk.starts_first))
            && w.ticket.parent.is_none()
            && !w.ticket.ask.claims_only()
        {
            kept.push(shared);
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
    Plan {
        entries,
        above_floor,
        boot_ms,
        early: walk.early,
    }
}

#[cfg(test)]
mod tests;
