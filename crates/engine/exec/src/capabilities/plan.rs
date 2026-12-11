//! The one rule that decides, before admission, whether a request can run on this host.

use super::{Declared, Enforcement, Limit, NotApplied, Probed};
use crate::process::guard::Guard;

/// The limits a command asks its unit for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Asked {
    /// The grant as a memory cap. The guard decides whether it must hold.
    pub memory: bool,
    /// The gate's memory high line, which needs a memory cap whatever the guard says.
    pub memory_soft: bool,
    pub swap_off: bool,
    pub cpu_weight: bool,
    pub write_cap: bool,
}

impl Asked {
    /// Only a write cap, for the check a run makes before it picks its targets.
    pub fn write_cap() -> Self {
        Self {
            write_cap: true,
            ..Self::default()
        }
    }

    /// Only the grant as a memory cap, for the check a command makes inside its queue lease.
    pub fn memory() -> Self {
        Self {
            memory: true,
            ..Self::default()
        }
    }

    /// Only the gate's memory high line, for the check the gate makes before its ladder.
    pub fn memory_soft() -> Self {
        Self {
            memory_soft: true,
            ..Self::default()
        }
    }
}

/// How each asked limit will hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub memory: Limit<()>,
    pub memory_soft: Limit<()>,
    pub swap_off: Limit<()>,
    pub cpu_weight: Limit<()>,
    pub write_cap: Limit<()>,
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

/// Whether `asked` can run on a host that declares `declared`, under `guard`, and how each limit
/// will hold. A kernel or a policed memory cap both satisfy a required guard. A limit the guard
/// turned off is not asked, so it is never reported as missing. An unread probe counts as absent,
/// except the write cap's: the launcher reads that counter at its start and stops a run it cannot
/// read, so only a host that declares the cap absent refuses it here.
pub fn plan(declared: &Declared, asked: &Asked, guard: Guard) -> Result<Planned, Refusal> {
    if asked.write_cap && declared.write_cap == Probed::Known(Enforcement::Absent) {
        return Err(Refusal::WriteCap);
    }
    let capped = matches!(
        declared.memory_cap,
        Probed::Known(Enforcement::Kernel | Enforcement::Policed { .. })
    );
    if asked.memory_soft && !capped {
        return Err(Refusal::SoftLine);
    }
    let guarded = guard == Guard::Required;
    if asked.memory && guarded && !capped {
        return Err(Refusal::MemoryGuard);
    }
    Ok(Planned {
        memory: grade(asked.memory && guarded, &declared.memory_cap),
        memory_soft: grade(asked.memory_soft, &declared.memory_soft),
        swap_off: grade(asked.swap_off && guarded, &declared.swap_off),
        cpu_weight: grade(asked.cpu_weight && guarded, &declared.cpu_weight),
        write_cap: grade(asked.write_cap, &declared.write_cap),
    })
}

/// How a limit will hold when it is asked of a host that declares `probed` for it.
fn grade(asked: bool, probed: &Probed<Enforcement>) -> Limit<()> {
    if !asked {
        return Limit::NotAsked;
    }
    match probed {
        Probed::Known(Enforcement::Kernel) => Limit::Kernel(()),
        Probed::Known(Enforcement::Policed { every }) => Limit::Policed {
            value: (),
            every: *every,
        },
        Probed::Known(Enforcement::Absent) => Limit::NotApplied {
            asked: (),
            why: NotApplied::HostLacks,
        },
        Probed::Unread(why) => Limit::NotApplied {
            asked: (),
            why: NotApplied::Unverified { why: why.clone() },
        },
    }
}
