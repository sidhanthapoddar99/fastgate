//! The name of a unit, which another process can use to find it again, and what a backend can say
//! about whether a unit still holds a process.

use crate::capabilities::Proof;
use fastgate_base::process::Identity;
use std::path::PathBuf;

/// The name of a unit. A launch record off Linux keeps it as written here; a Linux record keeps
/// its flat fields and derives it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Handle {
    /// A systemd slice: its unit name, its cgroup folder, and what proves the manager made it for
    /// this run, as far as that was recorded. Only the `systemd` backend acts on it, but a record
    /// that names one reads the same on every platform.
    Slice {
        unit: String,
        dir: PathBuf,
        ownership: super::ownership::SliceOwnership,
    },
    /// A process group, named by its leader.
    Group { leader: Identity },
    /// A fake backend's unit, named by its number.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake { id: u64 },
    /// A session a launcher leads, named by its leader and the session's number, which is the
    /// leader's ID. A target's or a case's process group inside it carries the same name, because
    /// a record names only a lease's unit.
    #[cfg(target_os = "macos")]
    Session { leader: Identity, session: u32 },
    /// A Job: a run Job's name, which its creator's session finds it by, or a nested Job's label,
    /// with the launcher that holds the run Job's only handle and the session it was made in.
    #[cfg(windows)]
    Job {
        name: String,
        launcher: Identity,
        session: u32,
    },
}

impl Handle {
    /// The process that holds this unit for its whole life and that a record names as its
    /// supervisor: a run Job's launcher, or the leader of a session. A slice or a process group
    /// names none here, because its record names its supervisor in fields of its own.
    pub fn holder(&self) -> Option<&Identity> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Session { leader, .. } => Some(leader),
            #[cfg(windows)]
            Self::Job { launcher, .. } => Some(launcher),
            _ => None,
        }
    }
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

impl Presence {
    /// Nothing when the unit is gone, and `held` when it may still hold work.
    pub(crate) fn gone(self, held: &str) -> Result<(), String> {
        match self {
            Self::Absent => Ok(()),
            Self::Unknown(why) => Err(why),
            Self::Present | Self::Retiring => Err(held.to_owned()),
        }
    }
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

/// What a sweep of a unit whose supervisor died did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swept {
    /// A hard stop went to every process of the unit that the sweep could prove was the unit's.
    /// Only a later census shows the unit empty.
    Sent,
    /// Nothing was left of the unit, shown to this bar, so no stop was sent.
    Gone(Proof),
}

/// Whether a unit was shown to have ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retirement {
    Proved(Proof),
    Unknown(String),
}
