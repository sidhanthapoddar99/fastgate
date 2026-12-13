//! The one rule that decides, before admission, whether a request can run on this host.

use super::{Declared, Enforcement, Probed};
use crate::process::guard::Guard;

/// The one limit a command asks about before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// The grant as a memory cap, for the check a command makes inside its queue lease. The guard
    /// decides whether it must hold.
    Memory,
    /// The gate's memory high line, for the check the gate makes before its ladder. It needs a
    /// memory cap whatever the guard says.
    MemorySoft,
    /// For the check a run makes before it picks its targets.
    WriteCap,
}

impl Asked {
    pub fn memory() -> Self {
        Self::Memory
    }
}

/// Why a request cannot run here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A write cap was asked and the host has no way to hold one.
    WriteCap,
    /// The gate's memory high line was asked and the host holds no memory cap.
    SoftLine,
    /// The guard is required and the host holds no memory cap.
    MemoryGuard,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::WriteCap => "this host cannot hold a write cap",
            Self::SoftLine => "this host holds no memory cap for the gate's memory high line",
            Self::MemoryGuard => "the memory guard is required and this host holds no memory cap",
        })
    }
}

/// Whether `asked` can run on a host that declares `declared`, under `guard`. A kernel or a policed
/// memory cap both satisfy a required guard. An unread probe counts as absent, except the write
/// cap's: the launcher reads that counter at its start and stops a run it cannot read, so only a
/// host that declares the cap absent refuses it here.
pub fn plan(declared: &Declared, asked: &Asked, guard: Guard) -> Result<(), Refusal> {
    let capped = matches!(
        declared.memory_cap,
        Probed::Known(Enforcement::Kernel | Enforcement::Policed { .. })
    );
    match asked {
        Asked::WriteCap if declared.write_cap == Probed::Known(Enforcement::Absent) => {
            Err(Refusal::WriteCap)
        }
        Asked::MemorySoft if !capped => Err(Refusal::SoftLine),
        Asked::Memory if guard == Guard::Required && !capped => Err(Refusal::MemoryGuard),
        Asked::WriteCap | Asked::MemorySoft | Asked::Memory => Ok(()),
    }
}
