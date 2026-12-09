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
