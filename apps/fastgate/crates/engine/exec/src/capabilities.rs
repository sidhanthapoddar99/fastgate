//! Guarantees offered by an execution backend before a workload starts.

/// How a process-tree memory limit is applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AggregateMemoryCap {
    Enforced,
    Advisory,
    None,
}

/// Whether the backend can prove retirement of the entire workload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetirementProof {
    Proved,
    Unknown,
}

/// The guarantees for a workload and the resources its supervisor can observe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub kill_tree: bool,
    pub cpu_and_peak_rss: bool,
    pub aggregate_memory_cap: AggregateMemoryCap,
    pub contain_session_escape: bool,
    pub retirement_proof: RetirementProof,
}

/// The backend has either a verified managed allocation or a local case supervisor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Allocation {
    Managed,
    Local,
}

/// Capabilities of the case backend in the verified allocation.
#[cfg(target_os = "linux")]
pub const fn for_allocation(allocation: Allocation) -> Capabilities {
    Capabilities {
        kill_tree: true,
        cpu_and_peak_rss: true,
        aggregate_memory_cap: match allocation {
            Allocation::Managed => AggregateMemoryCap::Enforced,
            Allocation::Local => AggregateMemoryCap::None,
        },
        contain_session_escape: true,
        retirement_proof: RetirementProof::Proved,
    }
}

#[cfg(target_os = "macos")]
pub const fn for_allocation(allocation: Allocation) -> Capabilities {
    Capabilities {
        kill_tree: true,
        cpu_and_peak_rss: true,
        aggregate_memory_cap: match allocation {
            Allocation::Managed => AggregateMemoryCap::Advisory,
            Allocation::Local => AggregateMemoryCap::None,
        },
        contain_session_escape: false,
        retirement_proof: RetirementProof::Unknown,
    }
}

#[cfg(windows)]
pub const fn for_allocation(allocation: Allocation) -> Capabilities {
    Capabilities {
        kill_tree: true,
        cpu_and_peak_rss: true,
        aggregate_memory_cap: match allocation {
            Allocation::Managed => AggregateMemoryCap::Enforced,
            Allocation::Local => AggregateMemoryCap::None,
        },
        contain_session_escape: true,
        retirement_proof: RetirementProof::Proved,
    }
}
