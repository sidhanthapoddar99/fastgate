//! Records a backend reports about a run's tree, kept apart from the backends so every platform
//! names them alike: what a failed manager call proved, why a retirement failed and what a tree
//! holds now.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use std::{fmt, io};

/// How long a refused or unsent Stop may still race with an end that systemd had already begun. A
/// refusal ends nothing, so waiting out the whole deadline would only delay the caller.
pub(crate) const COLLECTION_GRACE: Duration = Duration::from_secs(1);

/// What a failed manager call proved about submission.
#[derive(Debug)]
pub enum RunError {
    NotSpawned(io::Error),
    /// The manager's reply proves that it refused the request before queuing a job.
    Refused(io::Error),
    Unconfirmed(io::Error),
}

impl RunError {
    pub fn into_io(self) -> io::Error {
        match self {
            Self::NotSpawned(error) | Self::Refused(error) | Self::Unconfirmed(error) => error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetirementStage {
    ManagerQuery,
    InvocationLookup,
    Pin,
    Kill,
    /// The manager refused Stop, or the request never left this process.
    Stop,
    /// A pending child unit start prevents the Stop transaction from being queued.
    StopChildStarting,
    /// The request may have reached the manager, which may have queued the Stop job. Every failure
    /// that is not a known refusal is this one.
    StopUnconfirmed,
    PopulationRead,
    UnlinkRead,
    UnlinkWait,
    Submission,
}

impl fmt::Display for RetirementStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ManagerQuery => "manager query",
            Self::InvocationLookup => "invocation lookup",
            Self::Pin => "ownership pin",
            Self::Kill => "manager Kill",
            Self::Stop => "manager Stop",
            Self::StopChildStarting => "manager Stop while a child unit is starting",
            Self::StopUnconfirmed => "manager Stop without a confirmed reply",
            Self::PopulationRead => "cgroup population read",
            Self::UnlinkRead => "pinned cgroup unlink read",
            Self::UnlinkWait => "wait for the pinned cgroup to unlink",
            Self::Submission => "manager submission",
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RetirementError {
    pub stage: RetirementStage,
    pub detail: String,
}

impl RetirementError {
    pub fn new(stage: RetirementStage, detail: impl Into<String>) -> Self {
        Self {
            stage,
            detail: detail.into(),
        }
    }

    /// A Stop job may be queued, so collection can still unlink the cgroup until the cutoff.
    pub fn stop_may_be_queued(&self) -> bool {
        self.stage == RetirementStage::StopUnconfirmed
    }

    /// Until when the unit can still be seen to end after this failure. A Stop that may have
    /// reached the manager is followed until `deadline`. After any other failure only an end already
    /// under way can remove the cgroup, so the wait is short.
    pub fn follow_until(&self, deadline: Instant) -> Instant {
        if self.stop_may_be_queued() {
            deadline
        } else {
            deadline.min(Instant::now() + COLLECTION_GRACE)
        }
    }
}

impl fmt::Display for RetirementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.detail)
    }
}

impl std::error::Error for RetirementError {}

/// What a cgroup holds now: its memory, its peak and its CPU time. `None` once the cgroup is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Usage {
    /// Bytes in use that the kernel cannot simply drop: `memory.current` less the inactive page
    /// cache, which it gives back on demand. A build that reads gigabytes of files is not charged
    /// for keeping them cached.
    pub memory: u64,
    /// `memory.peak`, which counts cache too: an upper bound.
    pub peak: Option<u64>,
    pub cpu_usec: Option<u64>,
}

/// Counters verified by the launcher before it leaves the otherwise empty slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceMemory {
    pub owner: super::ownership::SliceOwnership,
    // Local OOM victims in the owned slice and direct launcher scope.
    pub kills: u64,
    // Sum of the local events from the owned slice and direct launcher scope.
    pub local_oom: u64,
    pub local_max: u64,
    pub max: u64,
    pub cpu_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_memory_peak: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap_at_peak: Option<u64>,
}

/// The times a run's slice met its own hard memory cap, from the slice's own memory events: the
/// counts its launcher reads once the run has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapHits {
    pub max: u64,
    pub oom: u64,
    pub kills: u64,
}

impl CapHits {
    /// Whether the cap made something fail: the kernel ran out of memory under it, or killed a
    /// process for it. Reaching the cap alone (`max`) means the kernel reclaimed memory, such as
    /// file cache, and nothing failed, so it is information only.
    pub fn failed(&self) -> bool {
        self.oom > 0 || self.kills > 0
    }
}

/// Which memory limit killed in a launcher's units.
#[derive(Debug)]
pub enum LauncherOom {
    SliceCap(u64),
    Scope,
}

/// The memory-pressure policy a lease's slice is verified to hold before its payload starts.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum MemoryHigh {
    #[default]
    Unlimited,
    Gate,
}
