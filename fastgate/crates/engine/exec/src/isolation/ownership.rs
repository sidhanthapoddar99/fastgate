//! What a run's record says proves that the systemd user manager made a slice for that run. It is
//! data a record carries on every platform; only the `systemd` backend acts on it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SliceOwnership {
    #[default]
    Unverified,
    /// Published before the manager client has permission to spawn.
    #[serde(rename = "claimed-before-submit")]
    Claimed {
        claim: String,
    },
    /// Published before invoking the manager.
    Submitting {
        claim: String,
    },
    Created {
        claim: String,
    },
    Owned {
        device: u64,
        inode: u64,
        invocation: String,
    },
}

impl SliceOwnership {
    pub fn claim(ack: &str) -> Self {
        Self::Claimed {
            claim: description(ack),
        }
    }

    pub fn submitting(ack: &str) -> Self {
        Self::Submitting {
            claim: description(ack),
        }
    }

    pub fn unverified(&self) -> bool {
        matches!(self, Self::Unverified)
    }
}

/// The description a run's slice carries, which names the run's launch acknowledgement.
pub fn description(ack: &str) -> String {
    format!("fast-gate launch {ack}")
}

/// A slice's cgroup folder held open. No platform but Linux has a cgroup tree, so none can be
/// held there, and a value that would need one cannot be made.
#[cfg(not(target_os = "linux"))]
#[derive(Debug)]
pub enum CgroupPin {}

#[cfg(not(target_os = "linux"))]
impl CgroupPin {
    pub fn try_clone(&self) -> std::io::Result<Self> {
        match *self {}
    }
}

#[cfg(not(target_os = "linux"))]
impl SliceOwnership {
    /// No cgroup can be pinned on this platform.
    pub fn pin(&self, dir: &std::path::Path) -> Result<CgroupPin, String> {
        Err(format!(
            "{} cannot be pinned: this platform has no cgroup tree",
            dir.display()
        ))
    }

    pub fn stop_pinned(
        &self,
        group: CgroupPin,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), super::outcome::RetirementError> {
        let _ = stopped;
        match group {}
    }
}
