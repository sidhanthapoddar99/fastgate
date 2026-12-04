//! What a ticket and a lease file hold: format 1 of the queue's on-disk records.
//!
//! The compatibility rule: a record only ever gains fields. A reader ignores fields it does not
//! know, and a field never changes its meaning, so every fastgate that reads format 1 reads a
//! record any later one writes. A change that cannot be made by adding goes in a new folder
//! beside `v1/`, never into these files.

use crate::model::RunId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// The format every record in `queue/v1/` is written in.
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
    COMPILER_CPU,
    SPECULATIVE_GRANT,
];

pub(crate) const SPECULATIVE_GRANT: &str = "speculative-grant";
pub(crate) const COMPILER_CPU: &str = "compiler-cpu-loan";
pub(crate) const CHILD_ALLOCATION: &str = "child-allocation";
pub(crate) const APPLICATION_GRANT: &str = "application-grant";
pub(crate) const EXPLICIT_SHARE: &str = "explicit-lease-share";

pub(crate) const CHECKOUT_CAP: &str = "checkout-cap";
pub(crate) const SHARE_PERCENT: &str = "share-percent";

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
    /// Optional work that may start only when the foreground queue is idle.
    Speculative,
}

/// A landing gate may be given a higher priority than everything else that waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", from = "String")]
pub enum Priority {
    Landing,
    Normal,
}

/// How a run holds a named lock: many readers, or one writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", from = "String")]
pub enum LockMode {
    Shared,
    Exclusive,
}

// A value a later version wrote reads as the most cautious one this version knows: a suite,
// which never uses the edit lane; normal priority, which passes no one; and an exclusive lock,
// which shares with no one.
impl From<String> for Class {
    fn from(s: String) -> Self {
        match s.as_str() {
            "edit" => Self::Edit,
            "speculative" => Self::Speculative,
            _ => Self::Suite,
        }
    }
}

impl From<String> for Priority {
    fn from(s: String) -> Self {
        if s == "landing" {
            Self::Landing
        } else {
            Self::Normal
        }
    }
}

impl From<String> for LockMode {
    fn from(s: String) -> Self {
        if s == "shared" {
            Self::Shared
        } else {
            Self::Exclusive
        }
    }
}

/// A claim on a counted resource, such as database connections: how many this run takes, and how
/// many there are, which the resource's owner knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub count: u32,
    pub capacity: u32,
    /// Whether `count` is per thread: the run takes `count` times the threads it is granted, so a
    /// range of threads shrinks to what the slot has free.
    #[serde(default)]
    pub per_thread: bool,
}

impl Slot {
    /// What a run granted `threads` takes.
    pub fn taken(&self, threads: u32) -> u32 {
        if self.per_thread {
            self.count.saturating_mul(threads)
        } else {
            self.count
        }
    }
}

/// The slot of a database server's connection pool.
pub fn connection_pool(server: &str) -> String {
    format!("{POOL_PREFIX}{server}")
}

/// The start of every connection pool's slot name.
pub const POOL_PREFIX: &str = "db:";

impl Ask {
    /// Claims `per_thread` connections for each thread granted from the pool of the database
    /// server `server`, which holds `size`. The server's identity names the pool, so every run on
    /// that server shares it; the broker sets `size`, and the smallest size any run declares binds.
    /// The identity may hold letters, digits and `._:-`, because the grant is listed in
    /// `FASTGATE_LEASE_SLOTS` as `name=count` joined by commas.
    pub fn connections(
        mut self,
        server: &str,
        per_thread: u32,
        size: u32,
    ) -> fastgate_diag::Result<Self> {
        let fine = |c: char| c.is_ascii_alphanumeric() || "._:-".contains(c);
        if server.is_empty() || !server.chars().all(fine) || per_thread == 0 {
            return Err(Box::new(fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::queue::BAD_POOL,
                format!(
                    "a connection pool needs a server identity of letters, digits and `._:-`, and at \
                     least one connection per thread: got `{server}` and {per_thread}"
                ),
            )));
        }
        let slot = Slot {
            count: per_thread,
            capacity: size,
            per_thread: true,
        };
        self.slots.insert(connection_pool(server), slot);
        Ok(self)
    }
}

impl Ask {
    /// Whether this asks for named slots and locks alone: a claim under an enclosing run, which
    /// adds no load to the machine.
    pub fn claims_only(&self) -> bool {
        self.threads_max == 0 && self.memory == 0
    }
}

/// What a run asks for. Threads are a range, because a runner fixes its width when it starts:
/// it gets as many as fit, up to `threads_max`, and waits until at least `threads_min` fit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub threads_min: u32,
    pub threads_max: u32,
    /// Bytes: the run's whole process tree at its peak.
    pub memory: u64,
    /// Independent limits for the two RAM-backed temporary areas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp: Option<TempLimits>,
    #[serde(default)]
    pub slots: BTreeMap<String, Slot>,
    #[serde(default)]
    pub locks: BTreeMap<String, LockMode>,
    /// It starts only when no other run holds a lease, and nothing new starts beside it: an
    /// estimate lowered to the most it may be granted holds only with the machine to itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alone: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempLimits {
    pub tmpdir: u64,
    pub scratch: u64,
}

impl TempLimits {
    pub const COLD: Self = Self {
        tmpdir: 1 << 30,
        scratch: 256 << 20,
    };

    pub fn max(self, other: Self) -> Self {
        Self {
            tmpdir: self.tmpdir.max(other.tmpdir),
            scratch: self.scratch.max(other.scratch),
        }
    }

    /// Explicit and older requests without learned temporary limits.
    pub fn for_memory(memory: u64) -> Self {
        Self {
            tmpdir: (memory / 4).clamp(1, 2 << 30),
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
        use fastgate_config::amount::Amount;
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

    pub(crate) fn needs_percentage(&self) -> bool {
        self.threads_percent.is_some() || self.memory_percent.is_some()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.threads.is_none() && self.memory.is_none() && !self.needs_percentage()
    }
}

/// Who asks: shown by `fastgate queue`, and used to take turns between projects.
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
}

/// A waiting run's ticket, `tickets/<run>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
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
    pub disk: Option<crate::disk::Policy>,
    /// Expected wall time from completed runs of the same workload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    pub asked_at_ms: u64,
    /// Where the run registered among all runs, counted under the admission lock, so two runs that
    /// asked in one millisecond go in the order they arrived. `0` from a writer that did not count.
    #[serde(default)]
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_root: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "crate::jobs::output::OutputBindings::is_empty"
    )]
    pub output_bindings: crate::jobs::output::OutputBindings,
    /// When the waiter registered on the boot clock. Its file's heartbeat uses the same clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered_tick: Option<u64>,
    /// A job's absolute deadline in boot milliseconds, in the fenced v2 queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_tick: Option<u64>,
    /// The budget this waiter is allowed to accept, even when a different caller is planning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<super::WaitingPolicy>,
    /// The enclosing registration owns this claim or funds its separately launched allocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Registration>,
    /// The features its readers must know to plan with it, from [`KNOWN_NEEDS`] for this version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

impl Ticket {
    pub(crate) fn explicit_share(&self) -> bool {
        self.parent.is_none()
            && !self.needs.iter().any(|need| need == APPLICATION_GRANT)
            && self.needs.iter().any(|need| need == EXPLICIT_SHARE)
    }

    pub(crate) fn allocation_parent(&self) -> Option<&Registration> {
        self.parent.as_ref().filter(|_| !self.ask.claims_only())
    }

    /// The allocation parent, when it was registered before this ticket, as a parent must be. A
    /// parent at or after its child is out of order, so its grant holds nothing of this ticket's.
    /// Every caller that asks whether a grant holds this ticket uses this one rule.
    pub(crate) fn earlier_allocation_parent(&self) -> Option<&Registration> {
        self.allocation_parent()
            .filter(|parent| parent.seq < self.seq)
    }

    pub(crate) fn supplemental_parent(&self) -> Option<&Registration> {
        self.parent.as_ref().filter(|_| self.ask.claims_only())
    }

    /// Durable registration order. Older, unnumbered tickets precede numbered ones and use time
    /// among themselves.
    pub fn arrival(&self) -> (u64, u64, &RunId) {
        (
            self.seq,
            if self.seq == 0 { self.asked_at_ms } else { 0 },
            &self.run,
        )
    }
}

/// The ledger root, run and sequence identify one registration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Registration {
    pub run: RunId,
    pub seq: u64,
    // Format 1 and imported jobs from older format 2 writers have no explicit root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_root: Option<String>,
}

impl Ticket {
    pub fn registration(&self) -> Registration {
        Registration {
            run: self.run.clone(),
            seq: self.seq,
            ledger_root: self.ledger_root.clone(),
        }
    }
}

/// What a run was granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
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
}
