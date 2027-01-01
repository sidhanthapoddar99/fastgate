//! What a ticket and a lease file hold: format 1 of the queue's on-disk records.
//!
//! The compatibility rule: a record only ever gains fields. A reader ignores fields it does not
//! know, and a field never changes its meaning, so every fastgate that reads format 1 reads a
//! record any later one writes. A field may be left out only when every reader takes its absence for
//! the one value that was ever written. Any other change goes in a new folder in a fresh queue
//! generation.

use fastgate_base::RunId;
use fastgate_base::starter::Starter;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The queue record format.
pub const FORMAT: u32 = 1;

/// The features of format 1 a record may need its readers to know, beyond the format itself. A
/// writer lists each one its record uses in `needs`; a reader that finds one it does not know reads
/// the record as damaged, which holds every waiter, rather than plan without it. So a later version
/// that adds a rule every admitter must keep can share the queue with this one safely.
pub const KNOWN_NEEDS: &[&str] = &[
    ALONE,
    CHECKOUT_CAP,
    SHARE_PERCENT,
    CHILD_ALLOCATION,
    APPLICATION_GRANT,
    EXPLICIT_SHARE,
    SERVICE_RELEASE,
];

pub const CHILD_ALLOCATION: &str = "child-allocation";
pub const APPLICATION_GRANT: &str = "application-grant";
pub const SERVICE_RELEASE: &str = "service-release";
pub const EXPLICIT_SHARE: &str = "explicit-lease-share";

pub const CHECKOUT_CAP: &str = "checkout-cap";
pub const SHARE_PERCENT: &str = "share-percent";

/// The run runs alone: nothing starts beside it.
pub const ALONE: &str = "alone";

/// What kind of run asks: the edit loop goes ahead of a suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", from = "String")]
pub enum Class {
    /// One test or a name filter: an agent waits on it while it edits.
    Edit,
    /// A whole target, a suite or a gate.
    Suite,
}

impl Class {
    /// The class as every document and the queue's history files spell it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Suite => "suite",
        }
    }
}

/// Priority carried by queue records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", from = "String")]
pub enum Priority {
    Normal,
}

// Future values default to suite order and normal priority.
impl From<String> for Class {
    fn from(s: String) -> Self {
        match s.as_str() {
            "edit" => Self::Edit,
            _ => Self::Suite,
        }
    }
}

impl From<String> for Priority {
    fn from(_: String) -> Self {
        Self::Normal
    }
}

/// A claim on a counted resource, such as the copies of a service: how many this run takes, and how
/// many there are, which the resource's owner knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub count: u32,
    pub capacity: u32,
}

impl Ask {
    pub fn external_minimum(&self) -> u64 {
        self.shared_memory
            .values()
            .copied()
            .fold(0, u64::saturating_add)
    }

    /// Whether this asks for named slots alone: a claim under an enclosing run, which adds no load to
    /// the machine.
    pub fn claims_only(&self) -> bool {
        self.threads_max == 0 && self.memory == 0
    }
}

/// A service's stable identity includes its hard limit. Its reservation can change between runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed: bool,
    pub name: String,
    pub limit: u64,
    /// The initial reservation before ten runs teach the queue a smaller one. Absent in leases
    /// from an older fastgate or when the full limit is reserved, in which case `limit` counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reservation: Option<u64>,
}

/// What a run asks for. Threads are a range, because a runner fixes its width when it starts:
/// it gets as many as fit, up to `threads_max`, and waits until at least `threads_min` fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub threads_min: u32,
    pub threads_max: u32,
    /// Bytes: the run's whole process tree at its peak.
    pub memory: u64,
    #[serde(default)]
    pub slots: BTreeMap<String, Slot>,
    /// Named external allowances included in memory. Each root borrower
    /// excludes the full amount from its own process limit. Older readers
    /// count it again for every borrower, which can only reduce admission.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shared_memory: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Service>,
    #[serde(default, skip_serializing_if = "unmeasured")]
    pub service_bytes: u64,
    /// It starts only when no other run holds a lease, and nothing new starts beside it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
    /// How far its grant may grow past `memory`. Only the run's own plan grants it, so a reader
    /// that does not know the field plans with the least the run may get.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grow: Option<Growth>,
    /// It borrows no threads of the reserve, because an earlier run like it was stopped for its
    /// memory after it had.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_loan: bool,
}

fn unmeasured(memory: &u64) -> bool {
    *memory == 0
}

/// Memory that follows the threads a run is granted, because a run on a quarter of the machine's
/// threads needs about a quarter of the memory. The run waits only for `Ask::memory`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Growth {
    /// The threads the first ready jobs can use, when fewer than the whole run may need.
    /// Older planners ignore the hint and can offer the full width as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_threads: Option<u32>,
    /// The indivisible part of the request, even when a forecast may settle lower.
    #[serde(default)]
    pub min_memory: u64,
    /// What earlier runs showed to be too little: the run starts with no less at first. Others may
    /// hold that much for good, so it lapses once the run has waited `known_ms`.
    #[serde(default)]
    pub known: u64,
    #[serde(default)]
    pub known_ms: u64,
    /// Fixed overhead on top of the per-thread allowance, including any service memory reserved
    /// beside the runner (`funding::Budget::require` adds the services' bytes here).
    #[serde(default)]
    pub base: u64,
    pub per_thread: u64,
    /// In the record of a granted run: what each thread that it takes later adds. `per_thread` is then
    /// the least that a thread may have. 0 in a record without it.
    #[serde(default, skip_serializing_if = "unmeasured")]
    pub each: u64,
    pub most: u64,
    /// The memory each thread used in earlier runs, with headroom; 0 while nothing measured it. It
    /// says how many threads a run may borrow on the memory it has, never what memory it gets.
    #[serde(default, skip_serializing_if = "unmeasured")]
    pub measured: u64,
    /// Original runner cost when the granted plan encodes a lower cost for live samples.
    /// A reader without samples must still fund ordinary growth at this rate.
    #[serde(default, skip_serializing_if = "unmeasured")]
    pub start_cost: u64,
    /// A complete runner beside services that fit this many threads in this many bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proven: Option<(u32, u64)>,
    /// Concurrent cases and peak bytes of a previous whole run, separate from its grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cases: Option<(u32, u64)>,
    /// What the run is worth giving on any number of threads, once that much is free: more than a
    /// thread's part. The run never waits for it. 0 when nothing says so.
    #[serde(default)]
    pub wanted: u64,
    /// In the record of a granted run: the most its memory may still grow to while it runs. `most`
    /// is then what the run started with, because an older program reads that number alone, and
    /// takes any width of a run that has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<u64>,
}

/// Independent limits for the two RAM-backed temporary areas of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempLimits {
    pub tmpdir: u64,
    pub scratch: u64,
}

impl TempLimits {
    /// The limits of a run that may use `memory` bytes.
    pub fn for_memory(memory: u64) -> Self {
        // Keep the quarter on small grants. A build can stage more programs in RAM once
        // it can leave 2 GiB for a compiler, and never takes more than half for files.
        let spare = memory.saturating_sub(2 << 30);
        Self {
            tmpdir: spare.clamp(memory / 4, memory / 2).max(1),
            scratch: (memory / 10).clamp(1, 256 << 20),
        }
    }
}

/// Resource ceilings. A percentage stays relative until the admission plan chooses its budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cap {
    pub threads: Option<u32>,
    pub memory: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<u8>,
}

impl Cap {
    pub fn strictest(self, other: Self) -> Self {
        fn minimum<T: Ord>(left: Option<T>, right: Option<T>) -> Option<T> {
            left.into_iter().chain(right).min()
        }
        Self {
            threads: minimum(self.threads, other.threads),
            memory: minimum(self.memory, other.memory),
            threads_percent: minimum(self.threads_percent, other.threads_percent),
            memory_percent: minimum(self.memory_percent, other.memory_percent),
        }
    }

    /// Resolve every percentage against the same effective CPU and memory budget.
    pub fn resolved(self, budget: &super::Budget) -> Self {
        use fastgate_base::amount::Amount;
        let threads = self
            .threads_percent
            .map(|p| Amount::Percent(p.min(100)).of(u64::from(budget.threads)) as u32);
        let memory = self
            .memory_percent
            .map(|p| Amount::Percent(p.min(100)).of(budget.memory));
        Self {
            threads: self.threads.into_iter().chain(threads).min(),
            memory: self.memory.into_iter().chain(memory).min(),
            ..Self::default()
        }
    }

    pub fn needs_percentage(&self) -> bool {
        self.threads_percent.is_some() || self.memory_percent.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.threads.is_none() && self.memory.is_none() && !self.needs_percentage()
    }
}

/// The request's identity, shown by `fastgate queue` and used for project and checkout limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Who {
    pub project: String,
    pub worktree: PathBuf,
    /// What the run checks, such as a target name, for a person to read.
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    /// The process that asked, and its start time in clock ticks since boot, so a reused process
    /// ID is never mistaken for it.
    pub pid: u32,
    pub pid_start: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// The fastgate home of the run, whose commands alone can end the services it leaves. Only for a
    /// person to read. A record of an older fastgate has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// Who started the command. Only for a person to read: no limit and no order looks at it.
    #[serde(default)]
    pub started_by: Starter,
    /// The version of fastgate that asked. Only for a person to read. A record of an older
    /// fastgate has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastgate: Option<String>,
}

/// A waiting run's ticket, `tickets/<run>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    /// Common and total CPUs of this peer for one plan. Recomputed for each caller.
    #[serde(skip)]
    pub overlap: Option<(u32, u32)>,
    pub format: u32,
    pub run: RunId,
    pub who: Who,
    pub ask: Ask,
    #[serde(default)]
    pub cap: Cap,
    /// A tighter limit shared by runs in the same checkout.
    #[serde(default, skip_serializing_if = "Cap::is_empty")]
    pub checkout_cap: Cap,
    /// The cgroups above the asking process that limit its memory, deepest first. The room each
    /// leaves is read again at every plan, never kept here, because it changes as runs come and go.
    #[serde(default)]
    pub bounds: Vec<PathBuf>,
    /// Filesystems this run can write to. Old tickets leave this unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk: Option<super::DiskPolicy>,
    /// Expected wall time from completed runs of the same workload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    /// How fast its busiest recent run went, to choose a width beside other suites.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<super::Pace>,
    /// How long after it registered it may still wait for a run that ends soon, when it could start
    /// on fewer threads. Unset by an older program, whose runs wait until they count as starved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wider_ms: Option<u64>,
    /// Where its first Cargo build goes, when it can do nothing else before that build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builds: Option<Builds>,
    pub asked_at_ms: u64,
    /// Where the run registered among all runs, counted under the admission lock, so two runs that
    /// asked in one millisecond go in the order they arrived. `0` before it registers.
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_root: Option<String>,
    /// When the waiter registered on the boot clock. Its file's heartbeat uses the same clock.
    pub registered_tick: u64,
    /// The budget this waiter is allowed to accept, even when a different caller is planning.
    pub policy: super::WaitingPolicy,
    /// The enclosing registration owns this claim or funds its separately launched allocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Registration>,
    /// The features its readers must know to plan with it, from [`KNOWN_NEEDS`] for this version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

impl Ticket {
    /// A grant can use only the CPUs the two callers have in common.
    /// Without placement information, distribute a partial grant evenly
    /// across its allowed set, rounding a fraction up for admission.
    pub fn on_common(&self, threads: u32) -> u32 {
        match self.overlap {
            Some((common, total)) if common < total => {
                let part = u64::from(threads) * u64::from(common);
                part.div_ceil(u64::from(total)).min(u64::from(common)) as u32
            }
            _ => threads,
        }
    }

    pub fn service_release(&self) -> bool {
        self.needs.iter().any(|need| need == SERVICE_RELEASE)
    }

    pub fn explicit_share(&self) -> bool {
        self.parent.is_none()
            && !self.needs.iter().any(|need| need == APPLICATION_GRANT)
            && self.needs.iter().any(|need| need == EXPLICIT_SHARE)
    }

    pub fn allocation_parent(&self) -> Option<&Registration> {
        self.parent.as_ref().filter(|_| !self.ask.claims_only())
    }

    /// The allocation parent, when it was registered before this ticket, as a parent must be. A
    /// parent at or after its child is out of order, so its grant holds nothing of this ticket's.
    /// Every caller that asks whether a grant holds this ticket uses this one rule.
    pub(crate) fn earlier_allocation_parent(&self) -> Option<&Registration> {
        self.allocation_parent()
            .filter(|parent| parent.seq < self.seq)
    }

    pub fn supplemental_parent(&self) -> Option<&Registration> {
        self.parent.as_ref().filter(|_| self.ask.claims_only())
    }

    /// Durable registration order.
    pub(crate) fn arrival(&self) -> (u64, &RunId) {
        (self.seq, &self.run)
    }
}

/// The folder that a run's Cargo builds write to. One Cargo has it at a time, so a run that starts
/// while another one builds there would hold its threads and only wait.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Builds {
    /// Names the folder: two runs with the same name build in the same one.
    pub folder: String,
    /// The file that is there once the run's first build has ended.
    pub ended: PathBuf,
    /// How long the run waits for another one's build at most. It then starts as if it named no
    /// folder, so a build that hangs refuses nobody.
    #[serde(default)]
    pub patience_ms: u64,
}

impl Builds {
    pub fn has_ended(&self) -> bool {
        self.ended.exists()
    }
}

/// The ledger root, run and sequence identify one registration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Registration {
    pub run: RunId,
    pub seq: u64,
    // The queue root that issued this registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_root: Option<String>,
}

impl Ticket {
    /// Drops what the run waits for only at first, when that time is over at `boot_ms`.
    pub fn lapse(&mut self, boot_ms: u64) {
        let waited = boot_ms.saturating_sub(self.registered_tick);
        if let Some(growth) = self.ask.grow.as_mut().filter(|g| waited >= g.known_ms) {
            growth.known = 0;
        }
        self.builds = self.builds.take().filter(|it| waited < it.patience_ms);
    }

    pub fn registration(&self) -> Registration {
        Registration {
            run: self.run.clone(),
            seq: self.seq,
            ledger_root: self.ledger_root.clone(),
        }
    }
}

/// Why the run started at this width. The live grant can change both its
/// threads and its memory, so the original numbers stay here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Start {
    Memory {
        threads: u32,
        #[serde(rename = "runner_memory_bytes")]
        runner: u64,
        #[serde(rename = "bytes_per_thread")]
        each: u64,
    },
    Threads {
        #[serde(rename = "threads")]
        available: u32,
        asked: u32,
    },
    Tools {
        threads: u32,
    },
}

impl Start {
    /// Whether memory, or threads that other runs held, kept the run from what its tools asked for.
    pub fn held_back(&self) -> bool {
        !matches!(self, Self::Tools { .. })
    }
}

/// What a run was granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Absent on older grants and on claims without threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
    /// The binding reserve at admission, including peers. Only Lease::kept is
    /// published as protection for future admissions and retirements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<Kept>,
    pub threads: u32,
    pub memory: u64,
    pub at_ms: u64,
    /// The boot-independent order of grants, taken under admission. Older launchers
    /// lack this order and keep their own floor, since they cannot read a retirement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u64>,
}

/// A running run's lease, `leases/<run>.json`: its ticket and what it was granted. Where its
/// command runs is in its launch record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    #[serde(flatten)]
    pub ticket: Ticket,
    pub grant: Grant,
    /// What the admitter's own config keeps free. Every admission keeps the strictest of its own
    /// and each live lease's, so versions and configs with different reserves never overcommit.
    /// A lease an older version wrote has none.
    #[serde(default)]
    pub kept: Option<Kept>,
}

/// What one admitter keeps free of the machine: its reserve's threads and memory, and its floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub threads: u32,
    pub memory: u64,
    pub floor: u64,
}

impl Lease {
    pub fn run(&self) -> &RunId {
        &self.ticket.run
    }

    /// A retained service owns memory without a runner or a launch to cancel.
    pub fn kept_service(&self) -> bool {
        self.grant.threads == 0
            && self.grant.memory > 0
            && self.ticket.parent.is_none()
            && self.ticket.ask.claims_only()
            && self.ticket.ask.shared_memory.len() == 1
            && self.ticket.ask.shared_memory.get(self.run().as_str()) == Some(&self.grant.memory)
    }
}

#[cfg(test)]
mod tests;
