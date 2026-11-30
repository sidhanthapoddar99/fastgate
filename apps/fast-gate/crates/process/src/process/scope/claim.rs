//! A runner slice can be reclaimed only through the claim submitted with its creation.

use super::{CGROUP_ROOT, manager_command, missing, retire_unit, wait};
use crate::client::{properties, property, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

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

    pub(super) fn observe(&self, dir: &Path, deadline: Instant) -> Result<Observed, String> {
        self.check()?;
        if missing(dir) {
            return Ok(Observed::Absent);
        }
        let fields = self.manager_fields(deadline)?;
        if property(&fields, "LoadState") == Some("not-found") && missing(dir) {
            return Ok(Observed::Absent);
        }
        if property(&fields, "Description") != Some(self.description().as_str()) {
            return Err(format!("systemd reports another owner for {}", self.name));
        }
        self.pin(dir, &fields)
    }

    pub(super) fn manager_fields(&self, deadline: Instant) -> Result<String, String> {
        properties(
            &mut manager_command("systemctl"),
            &self.name,
            &[
                "LoadState",
                "Description",
                "ControlGroup",
                "ControlGroupId",
                "InvocationID",
            ],
            deadline,
        )
    }

    pub(super) fn pin(&self, dir: &Path, fields: &str) -> Result<Observed, String> {
        let group = property(fields, "ControlGroup").unwrap_or_default();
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
        // ControlGroup is a reusable pathname. The manager's cgroup ID binds the
        // invocation to the kernel inode even if the pathname changes after the read.
        let group_id = property(fields, "ControlGroupId")
            .and_then(|id| id.parse::<u64>().ok())
            .filter(|id| *id != 0)
            .ok_or_else(|| format!("systemd did not supply a cgroup ID for {}", self.name))?;
        if group_id != stat.st_ino || stat.st_nlink == 0 {
            return Err(format!(
                "systemd's cgroup for {} changed before pinning",
                self.name
            ));
        }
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
    pub(super) fn recover(
        &self,
        dir: &Path,
        deadline: Instant,
        stop: impl FnOnce(&str, &OwnedFd) -> Result<(), String>,
    ) -> Result<(), String> {
        match self.observe(dir, deadline)? {
            Observed::Absent if matches!(self.phase, Phase::Bound(_)) => Ok(()),
            Observed::Absent => Err(format!(
                "runner slice {} is absent but its creation was unconfirmed",
                self.name
            )),
            Observed::Bound(pin, identity) => {
                let result = retire_unit::object(&identity.invocation, deadline)
                    .and_then(|object| stop(&object, &pin));
                let removed = || rustix::fs::fstat(&pin).is_ok_and(|stat| stat.st_nlink == 0);
                if removed() {
                    return Ok(());
                }
                result?;
                if wait(deadline.saturating_duration_since(Instant::now()), removed) {
                    Ok(())
                } else {
                    Err(format!("runner slice {} has not retired", self.name))
                }
            }
        }
    }
}
