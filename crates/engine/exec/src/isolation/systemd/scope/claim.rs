//! A runner slice can be reclaimed only through the claim submitted with its creation.

use super::fault::{Fault, Kind};
use super::{CGROUP_ROOT, invocation_path, manager_command, missing};
use crate::isolation::poll::wait_until;
use crate::isolation::systemd::cgroup;
use crate::isolation::systemd::client::{properties, property, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The name and unique description recorded before submitting a transient slice.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceClaim {
    name: String,
    nonce: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logical: Option<String>,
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
    pub(super) fn new(name: &str, logical: Option<&str>) -> Result<Self, String> {
        super::name::check(name, logical.unwrap_or(name))?;
        let nonce = std::fs::read_to_string("/proc/sys/kernel/random/uuid")
            .map_err(|e| format!("could not name the runner slice claim: {e}"))?;
        let claim = Self {
            name: name.to_owned(),
            nonce: nonce.trim().to_owned(),
            logical: logical.map(str::to_owned),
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

    #[cfg(test)]
    pub(crate) fn nonce(&self) -> &str {
        &self.nonce
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn logical(&self) -> Option<&str> {
        self.logical.as_deref()
    }

    /// Whether this record proves its slice was never created: its creation was never confirmed,
    /// and systemd must refuse its name, which StartTransientUnit received exactly as written here.
    pub(super) fn never_created(&self) -> bool {
        matches!(self.phase, Phase::Pending)
            && self.check().is_ok()
            && super::name::impossible(&self.name)
    }

    /// Whether systemd confirmed this slice's creation, with a valid invocation.
    pub(super) fn bound(&self) -> bool {
        self.check().is_ok()
            && matches!(&self.phase, Phase::Bound(identity) if valid_invocation(&identity.invocation))
    }

    pub(super) fn description(&self) -> String {
        match &self.logical {
            Some(logical) => format!("fast-gate runner {} {logical}", self.nonce),
            None => format!("fast-gate runner {}", self.nonce),
        }
    }

    pub(super) fn observe(&self, dir: &Path, deadline: Instant) -> Result<Observed, String> {
        self.observe_kept(dir, deadline).map_err(|fault| fault.why)
    }

    /// `observe`, with each failure's kind, as a sweep tells a kept record.
    fn observe_kept(&self, dir: &Path, deadline: Instant) -> Result<Observed, Fault> {
        let unchecked = |why| Fault::new(Kind::Unchecked, why);
        self.check().map_err(unchecked)?;
        if missing_until(dir, deadline).map_err(unchecked)? {
            return Ok(Observed::Absent);
        }
        let fields = self.manager_fields(deadline).map_err(unchecked)?;
        if property(&fields, "LoadState") == Some("not-found")
            && missing_until(dir, deadline).map_err(unchecked)?
        {
            return Ok(Observed::Absent);
        }
        if property(&fields, "Description") != Some(self.description().as_str()) {
            let why = format!("systemd reports another owner for {}", self.name);
            return Err(Fault::new(Kind::OtherOwner, why));
        }
        self.pin(dir, &fields, deadline)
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

    pub(super) fn pin(
        &self,
        dir: &Path,
        fields: &str,
        deadline: Instant,
    ) -> Result<Observed, Fault> {
        let group = property(fields, "ControlGroup").unwrap_or_default();
        let same = Path::new(group)
            .strip_prefix("/")
            .is_ok_and(|relative| Path::new(CGROUP_ROOT).join(relative) == dir);
        let invocation = property(fields, "InvocationID").filter(|id| valid_invocation(id));
        let Some(invocation) = invocation.filter(|_| same) else {
            let why = format!("systemd did not verify the cgroup for {}", self.name);
            return Err(Fault::new(Kind::Unchecked, why));
        };
        let (pinned, stat) = pin_until(dir, property(fields, "ControlGroupId"), deadline)
            .map_err(|why| Fault::new(Kind::Unchecked, why))?;
        let identity = Identity {
            device: stat.st_dev,
            inode: stat.st_ino,
            invocation: invocation.to_owned(),
        };
        if matches!(&self.phase, Phase::Bound(known) if *known != identity) {
            let why = format!("the runner slice {} changed identity", self.name);
            return Err(Fault::new(Kind::OtherOwner, why));
        }
        Ok(Observed::Bound(pinned, identity))
    }

    pub(super) fn invocation(&self) -> Option<&str> {
        match &self.phase {
            Phase::Bound(identity) => Some(&identity.invocation),
            Phase::Pending => None,
        }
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
    ) -> Result<(), Fault> {
        match self.observe_kept(dir, deadline)? {
            Observed::Absent if matches!(self.phase, Phase::Bound(_)) => Ok(()),
            Observed::Absent => {
                let why = format!(
                    "runner slice {} is absent but its creation was unconfirmed",
                    self.name
                );
                Err(Fault::new(Kind::Unconfirmed, why))
            }
            Observed::Bound(pin, identity) => {
                let pin = Arc::new(pin);
                // Keep the last failed probe, so a slice that never proved retired says why.
                let read_error = std::cell::RefCell::new(None);
                let removed = || {
                    let pin = Arc::clone(&pin);
                    match cgroup::within(deadline, move || cgroup::unlinked(&pin)) {
                        Ok(gone) => {
                            read_error.replace(None);
                            gone
                        }
                        Err(error) => {
                            read_error.replace(Some(error.to_string()));
                            false
                        }
                    }
                };
                if removed() {
                    return Ok(());
                }
                invocation_path::for_invocation(&identity.invocation)
                    .and_then(|object| stop(&object, &pin))
                    .map_err(|why| Fault::new(Kind::Running, why))?;
                if wait_until(deadline, Duration::from_millis(20), removed) {
                    Ok(())
                } else {
                    let mut why = format!("runner slice {} has not retired", self.name);
                    if let Some(error) = read_error.take() {
                        why = format!("{why}: the last unlink probe failed: {error}");
                    }
                    Err(Fault::new(Kind::Running, why))
                }
            }
        }
    }
}

pub(super) fn missing_until(dir: &Path, deadline: Instant) -> Result<bool, String> {
    let path = dir.to_path_buf();
    cgroup::within(deadline, move || Ok(missing(&path)))
        .map_err(|e| format!("could not check the cgroup {}: {e}", dir.display()))
}

fn pin_until(
    dir: &Path,
    group_id: Option<&str>,
    deadline: Instant,
) -> Result<(OwnedFd, rustix::fs::Stat), String> {
    let path = dir.to_path_buf();
    let group_id = group_id.map(str::to_owned);
    cgroup::within(deadline, move || {
        let pin = rustix::fs::openat2(
            CWD,
            path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        let stat = cgroup::verify_id(&pin, group_id.as_deref()).map_err(io::Error::other)?;
        Ok((pin, stat))
    })
    .map_err(|e| format!("could not pin claimed runner slice {}: {e}", dir.display()))
}
