//! A runner slice can be reclaimed only through the claim submitted with its creation.

use super::fault::{Fault, Kind};
use super::{CGROUP_ROOT, RetirementError, inactive_without_job, invocation_path, missing};
use crate::isolation::outcome::COLLECTION_GRACE;
use crate::isolation::systemd::bus::properties;
use crate::isolation::systemd::cgroup::{self, unlink::answer_by};
use crate::isolation::systemd::client::{property, valid_invocation};
use rustix::fd::OwnedFd;
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

pub(super) mod events;
#[cfg(test)]
mod tests;

/// The name and unique description recorded before submitting a transient slice.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceClaim {
    name: String,
    nonce: String,
    logical: String,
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
    pub(super) fn new(name: &str, logical: &str) -> Result<Self, String> {
        super::name::check(name, logical)?;
        let nonce = std::fs::read_to_string("/proc/sys/kernel/random/uuid")
            .map_err(|e| format!("could not name the runner slice claim: {e}"))?;
        let claim = Self {
            name: name.to_owned(),
            nonce: nonce.trim().to_owned(),
            logical: logical.to_owned(),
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

    pub(super) fn logical(&self) -> &str {
        &self.logical
    }

    /// Whether this record proves its slice was never created: its creation was never confirmed,
    /// and systemd must refuse its name, which StartTransientUnit received exactly as written here.
    pub(super) fn never_created(&self) -> bool {
        matches!(self.phase, Phase::Pending)
            && self.check().is_ok()
            && super::name::impossible(&self.name)
    }

    pub(super) fn description(&self) -> String {
        format!("fast-gate runner {} {}", self.nonce, self.logical)
    }

    pub(super) fn observe(&self, dir: &Path, deadline: Instant) -> Result<Observed, String> {
        self.observe_kept(dir, deadline).map_err(|fault| fault.why)
    }

    /// `observe`, with each failure's kind, as a sweep tells a kept record.
    fn observe_kept(&self, dir: &Path, deadline: Instant) -> Result<Observed, Fault> {
        self.observe_kept_with(dir, deadline, |end| self.manager_fields(end))
    }

    fn observe_kept_with(
        &self,
        dir: &Path,
        deadline: Instant,
        read_fields: impl FnOnce(Instant) -> Result<String, String>,
    ) -> Result<Observed, Fault> {
        let unchecked = |why| Fault::new(Kind::Unchecked, why);
        self.check().map_err(unchecked)?;
        if missing_until(dir, deadline).map_err(unchecked)? {
            return Ok(Observed::Absent);
        }
        let fields = read_fields(deadline).map_err(unchecked)?;
        // A retired transient slice loads as an inactive placeholder with systemd's default
        // description; once its cgroup is gone, that is retirement, not another owner.
        if inactive_without_job(&fields) {
            return match vanished_until(dir, deadline).map_err(unchecked)? {
                true => Ok(Observed::Absent),
                false => Err(unchecked(format!(
                    "systemd reports {} inactive while its cgroup remains",
                    self.name
                ))),
            };
        }
        if property(&fields, "Description") != Some(self.description().as_str()) {
            let why = format!("systemd reports another owner for {}", self.name);
            return Err(Fault::new(Kind::OtherOwner, why));
        }
        self.pin(dir, &fields, deadline)
    }

    pub(super) fn manager_fields(&self, deadline: Instant) -> Result<String, String> {
        properties(
            &self.name,
            &[
                "LoadState",
                "ActiveState",
                "Job",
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
        let unchecked = |why| Fault::new(Kind::Unchecked, why);
        let group = property(fields, "ControlGroup").unwrap_or_default();
        let same = Path::new(group)
            .strip_prefix("/")
            .is_ok_and(|relative| Path::new(CGROUP_ROOT).join(relative) == dir);
        let invocation = property(fields, "InvocationID").filter(|id| valid_invocation(id));
        let Some(invocation) = invocation.filter(|_| same) else {
            if missing_until(dir, deadline).map_err(unchecked)? {
                return Ok(Observed::Absent);
            }
            let why = format!("systemd did not verify the cgroup for {}", self.name);
            return Err(Fault::new(Kind::Unchecked, why));
        };
        let Some((pinned, stat)) =
            pin_until(dir, property(fields, "ControlGroupId"), deadline).map_err(unchecked)?
        else {
            return Ok(Observed::Absent);
        };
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

    /// Keep ambiguous claims. A lost reply can still materialize the unit.
    pub(super) fn recover(
        &self,
        dir: &Path,
        deadline: Instant,
        stop: impl FnOnce(&str, &OwnedFd, Instant) -> Result<(), RetirementError>,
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
            Observed::Bound(pin, identity) => self
                .stop_bound(&Arc::new(pin), &identity.invocation, deadline, stop)
                .map_err(|why| Fault::new(Kind::Running, why)),
        }
    }

    /// Whether the start this claim was recorded for can no longer make a slice in `dir`, once the
    /// run that asked for it ended: systemd has none by that name, and answered twice. The bus
    /// passes calls on in the order they came, and the second one leaves only after the first was
    /// answered, so it follows everything the ended run sent.
    pub(super) fn start_is_over(&self, dir: &Path, deadline: Instant) -> bool {
        let names = [
            "Job",
            "LoadState",
            "ActiveState",
            "InvocationID",
            "ControlGroupId",
        ];
        let none = || {
            let fields = properties(&self.name, &names, deadline);
            fields.is_ok_and(|fields| inactive_without_job(&fields))
        };
        none() && none() && missing_until(dir, deadline) == Ok(true)
    }

    /// Only the original pin's unlink proves that this activation retired. `stop` gets the time by
    /// which it must have its answer.
    pub(super) fn stop_bound(
        &self,
        pin: &Arc<OwnedFd>,
        invocation: &str,
        deadline: Instant,
        stop: impl FnOnce(&str, &OwnedFd, Instant) -> Result<(), RetirementError>,
    ) -> Result<(), String> {
        let mut read_error = None;
        let mut removed = || {
            let pin = Arc::clone(pin);
            match cgroup::within(deadline, move || cgroup::unlinked(&pin)) {
                Ok(gone) => {
                    read_error = None;
                    gone
                }
                Err(error) => {
                    read_error = Some(error);
                    false
                }
            }
        };
        if removed() {
            return Ok(());
        }
        let object = invocation_path::for_invocation(invocation)?;
        if let Err(failed) = stop(&object, pin, answer_by(deadline)) {
            return events::ended_meanwhile(pin, failed, deadline).map_err(|e| e.to_string());
        }
        if events::wait_for_unlink(pin, deadline, removed) {
            return Ok(());
        }
        let mut why = format!("runner slice {} has not retired", self.name);
        if let Some(error) = read_error {
            why = format!("{why}: the last unlink probe failed: {error}");
        }
        Err(why)
    }
}

fn missing_until(dir: &Path, deadline: Instant) -> Result<bool, String> {
    let path = dir.to_path_buf();
    cgroup::within(deadline, move || Ok(missing(&path)))
        .map_err(|e| format!("could not check the cgroup {}: {e}", dir.display()))
}

fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?)
}

fn open_dir_if_present(dir: &Path, deadline: Instant) -> Result<Option<OwnedFd>, String> {
    let path = dir.to_path_buf();
    cgroup::within(deadline, move || match open_dir(&path) {
        Ok(fd) => Ok(Some(fd)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    })
    .map_err(|e| format!("could not check the cgroup {}: {e}", dir.display()))
}

fn vanished_until(dir: &Path, deadline: Instant) -> Result<bool, String> {
    if missing_until(dir, deadline)? {
        return Ok(true);
    }
    let Some(pin) = open_dir_if_present(dir, deadline)? else {
        return Ok(true);
    };
    let pin = Arc::new(pin);
    let until = deadline.min(Instant::now() + COLLECTION_GRACE);
    let gone = events::wait_for_unlink(&pin, until, || {
        let pin = Arc::clone(&pin);
        cgroup::within(until, move || cgroup::unlinked(&pin)).unwrap_or(false)
    });
    if !gone {
        return Ok(false);
    }
    missing_until(dir, deadline)
}

fn pin_until(
    dir: &Path,
    group_id: Option<&str>,
    deadline: Instant,
) -> Result<Option<(OwnedFd, rustix::fs::Stat)>, String> {
    let path = dir.to_path_buf();
    let group_id = group_id.map(str::to_owned);
    cgroup::within(deadline, move || {
        let pin = match open_dir(&path) {
            Ok(pin) => pin,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let stat = cgroup::verify_id(&pin, group_id.as_deref()).map_err(io::Error::other)?;
        Ok(Some((pin, stat)))
    })
    .map_err(|e| format!("could not pin claimed runner slice {}: {e}", dir.display()))
}
