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
