//! What a unit is asked for before it is made.

use super::types::CpuClass;
use std::time::Instant;

/// Where a unit sits in a lease's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The unit of a whole run or lease.
    Lease,
    /// A target's unit inside it.
    Target(usize),
    /// One part of a target.
    Part { target: usize, part: usize },
    /// One case of a target.
    Case(usize),
}

/// What names a unit: the run or lease it belongs to, and its level in that tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitName {
    pub registration: String,
    pub level: Level,
}

/// What a new unit is asked for. A backend that cannot apply part of it refuses to make the unit,
/// so a unit never exists with less than its spec asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitSpec {
    pub name: UnitName,
    pub memory: Option<u64>,
    /// The gate's memory high line.
    pub memory_soft: Option<u64>,
    pub swap_off: bool,
    /// The CPU class, at the lease level only.
    pub cpu: Option<CpuClass>,
    pub io_accounting: bool,
    /// When making the unit must have finished.
    pub deadline: Instant,
}

impl UnitSpec {
    /// A run's own unit: swap off, every other limit inherited from the unit around it.
    pub fn run(registration: &str, deadline: Instant) -> Self {
        Self {
            swap_off: true,
            ..Self::nested(registration.to_owned(), Level::Lease, deadline)
        }
    }

    /// A unit that asks nothing of its own, so the unit around it sets every limit.
    pub fn nested(registration: String, level: Level, deadline: Instant) -> Self {
        Self {
            name: UnitName {
                registration,
                level,
            },
            memory: None,
            memory_soft: None,
            swap_off: false,
            cpu: None,
            io_accounting: false,
            deadline,
        }
    }

    /// The same unit with swap left as the unit around it has it, for a run whose guard is off.
    pub fn swap_inherited(mut self) -> Self {
        self.swap_off = false;
        self
    }
}
