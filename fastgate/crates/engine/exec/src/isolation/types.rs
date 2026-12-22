//! Plain values the isolation code takes and gives. They are exec's own, so a caller converts its
//! scheduling types at the call site and exec depends on no scheduling crate.

/// The CPU class a lease's unit is weighted for: the edit loop, or a suite that yields to it. Each
/// also has a low form, for a machine on which every run gives way to other programs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuClass {
    Edit,
    Suite,
    LowEdit,
    LowSuite,
}

/// The CPU weight of an edit run's slice: systemd's default, so an edit run takes no CPU from work
/// outside fastgate, which keeps the same default.
pub const EDIT_WEIGHT: u32 = 100;

/// The CPU weight of a suite's slice: a tenth of an edit run's, so on a busy CPU the edit loop runs
/// first, and suites also yield to work outside fastgate.
pub const SUITE_WEIGHT: u32 = 10;

/// The CPU weights of the low forms: a tenth of the usual ones, which for a suite is the least
/// systemd takes.
const LOW_EDIT_WEIGHT: u32 = 10;
const LOW_SUITE_WEIGHT: u32 = 1;

/// The CPU weight of a run of `class`.
pub fn weight(class: CpuClass) -> u32 {
    match class {
        CpuClass::Edit => EDIT_WEIGHT,
        CpuClass::Suite => SUITE_WEIGHT,
        CpuClass::LowEdit => LOW_EDIT_WEIGHT,
        CpuClass::LowSuite => LOW_SUITE_WEIGHT,
    }
}

/// A cgroup's hard memory limit and the bytes the kernel charges to it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReading {
    pub max: u64,
    pub used: u64,
}
