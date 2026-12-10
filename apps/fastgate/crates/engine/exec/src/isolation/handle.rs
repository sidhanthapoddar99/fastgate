//! The name of a unit, which another process can use to find it again, and what a backend can say
//! about whether a unit still holds a process.

use crate::capabilities::Proof;
use fastgate_base::process::Identity;
use std::path::PathBuf;

/// The name of a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handle {
    /// A systemd slice: its unit name and its cgroup folder.
    Slice { unit: String, dir: PathBuf },
    /// A process group, named by its leader.
    Group { leader: Identity },
    /// A fake backend's unit, named by its number.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake { id: u64 },
}

/// What a process that has only a unit's name can tell about whether the unit still holds work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Present,
    /// Its processes are being ended, or it may still be made; its room stays charged.
    Retiring,
    Absent,
    /// It could not be told, and why; its room stays charged.
    Unknown(String),
}

/// Whether a process belongs to a unit, by its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    Member,
    NotMember,
    Unknown(String),
}

/// Whether a unit holds a process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Census {
    Populated {
        members: Option<u32>,
    },
    /// Nothing is left, shown to this bar.
    Empty(Proof),
    Unreadable(String),
}

/// Whether a unit was shown to have ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retirement {
    Proved(Proof),
    Unknown(String),
}
