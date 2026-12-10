//! Records a backend reports about a run's tree, kept apart from the backends so every platform
//! names them alike: what a failed manager call proved, why a retirement failed and what a tree
//! holds now.

use serde::Serialize;
use std::{fmt, io};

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
}

impl fmt::Display for RetirementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.stage, self.detail)
    }
}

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
