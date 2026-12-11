//! Plain values the isolation code takes and gives. They are exec's own, so a caller converts its
//! scheduling types at the call site and exec depends on no scheduling crate.

/// The CPU class a lease's unit is weighted for: the edit loop, or a suite that yields to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuClass {
    Edit,
    Suite,
}

/// The CPU weight of an edit run's slice: systemd's default, so an edit run takes no CPU from work
/// outside fastgate, which keeps the same default.
pub const EDIT_WEIGHT: u32 = 100;

/// The CPU weight of a suite's slice: a tenth of an edit run's, so on a busy CPU the edit loop runs
/// first, and suites also yield to work outside fastgate.
pub const SUITE_WEIGHT: u32 = 10;

/// The CPU weight of a run of `class`.
pub fn weight(class: CpuClass) -> u32 {
    match class {
        CpuClass::Edit => EDIT_WEIGHT,
        CpuClass::Suite => SUITE_WEIGHT,
    }
}

/// A cgroup's hard memory limit and the bytes the kernel charges to it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReading {
    pub max: u64,
    pub used: u64,
}
