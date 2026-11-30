//! A runner slice can be reclaimed only through the claim submitted with its creation.

use super::{CGROUP_ROOT, emptied, manager_command, missing, systemctl};
use crate::client::{properties, property, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// The name and unique description recorded before submitting a transient slice.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceClaim {
    name: String,
    nonce: String,
    #[serde(default)]
    phase: Phase,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Phase {
    #[default]
    Pending,
    Bound(Identity),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct Identity {
    device: u64,
    inode: u64,
    invocation: String,
}

pub(super) enum Observed {
    Absent,
    Queued,
    Bound(OwnedFd, Identity),
}

impl SliceClaim {
    pub(super) fn new(name: &str) -> Result<Self, String> {
        let nonce = std::fs::read_to_string("/proc/sys/kernel/random/uuid")
            .map_err(|e| format!("could not name the runner slice claim: {e}"))?;
        let claim = Self {
            name: name.to_owned(),
            nonce: nonce.trim().to_owned(),
            phase: Phase::Pending,
        };
        claim.check()?;
        Ok(claim)
    }

    fn check(&self) -> Result<(), String> {
        if self.nonce.len() == 36
            && self.nonce.bytes().enumerate().all(|(i, ch)| match i {
                8 | 13 | 18 | 23 => ch == b'-',
                _ => ch.is_ascii_hexdigit(),
            })
        {
            Ok(())
        } else {
            Err("the runner slice claim has an invalid nonce".into())
        }
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn description(&self) -> String {
        format!("fast-gate runner {}", self.nonce)
    }

    pub(super) fn observe(&self, dir: &Path) -> Result<Observed, String> {
        self.check()?;
        // A confirmed activation cannot arrive late. Once its cgroup is gone, systemd may
        // replace the unloaded transient unit with a placeholder under the same name.
        if matches!(self.phase, Phase::Bound(_)) && missing(dir) {
            return Ok(Observed::Absent);
        }
        let fields = properties(
            &mut manager_command("systemctl"),
            &self.name,
            &["LoadState", "Description", "ControlGroup", "InvocationID"],
            Duration::from_secs(5),
        )?;
        if property(&fields, "LoadState") == Some("not-found") && missing(dir) {
            return Ok(Observed::Absent);
        }
        if property(&fields, "Description") != Some(self.description().as_str()) {
            return Err(format!("systemd reports another owner for {}", self.name));
        }
        let group = property(&fields, "ControlGroup").unwrap_or_default();
        if group.is_empty() && missing(dir) {
            return match &self.phase {
                Phase::Pending => Ok(Observed::Queued),
                Phase::Bound(known)
                    if property(&fields, "InvocationID") == Some(known.invocation.as_str()) =>
                {
                    Ok(Observed::Queued)
                }
                Phase::Bound(_) => Err(format!("the runner slice {} changed identity", self.name)),
            };
        }
        self.pin(dir, &fields, group)
    }

    fn pin(&self, dir: &Path, fields: &str, group: &str) -> Result<Observed, String> {
        let same = Path::new(group)
            .strip_prefix("/")
            .is_ok_and(|relative| Path::new(CGROUP_ROOT).join(relative) == dir);
        let invocation = property(fields, "InvocationID").filter(|id| valid_invocation(id));
        let Some(invocation) = invocation.filter(|_| same) else {
            return Err(format!(
                "systemd did not verify the cgroup for {}",
                self.name
            ));
        };
        let pinned = rustix::fs::openat2(
            CWD,
            dir,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .map_err(|e| format!("could not pin claimed runner slice {}: {e}", dir.display()))?;
        let stat = rustix::fs::fstat(&pinned).map_err(|e| e.to_string())?;
        let identity = Identity {
            device: stat.st_dev,
            inode: stat.st_ino,
            invocation: invocation.to_owned(),
        };
        if matches!(&self.phase, Phase::Bound(known) if *known != identity) {
            return Err(format!("the runner slice {} changed identity", self.name));
        }
        Ok(Observed::Bound(pinned, identity))
    }

    pub(super) fn bind(&mut self, proof: Identity) {
        self.phase = Phase::Bound(proof);
    }

    /// Keep ambiguous claims on this boot. A lost reply can still materialize the unit.
    pub(super) fn recover(&self, dir: &Path) -> Result<(), String> {
        let state = self.observe(dir)?;
        if matches!(state, Observed::Absent) {
            if matches!(self.phase, Phase::Bound(_)) {
                return Ok(());
            }
            return Err(format!(
                "runner slice {} is absent but its creation was unconfirmed",
                self.name
            ));
        }
        systemctl(&["stop"], &self.name)?;
        if emptied(dir)? {
            Ok(())
        } else {
            Err(format!("runner slice {} still has processes", self.name))
        }
    }
}
