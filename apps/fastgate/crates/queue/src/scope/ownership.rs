//! A planned name carries no authority. The manager must create the unit and the cgroup must
//! still be the one it created before fastgate reads it as evidence or acts on it.

use super::{MemoryHigh, Slice, client, user_command};
use fastgate_process::cgroup;
use fastgate_process::client::{
    Capture, RunError, busctl_timeout, property, run_tracked_until, valid_invocation,
};
use fastgate_process::process::scope::{RetirementError, RetirementStage, inactive_without_job};
use rustix::fd::OwnedFd;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

mod monitor;
mod pin;
mod retire;
mod submission;
#[cfg(test)]
pub(crate) use pin::{stall_probe, take_counter_stall, with_stalled_counter, with_stalled_pin};

const CREATED_PROPERTIES: &[&str] = &[
    "Description",
    "ControlGroup",
    "ControlGroupId",
    "InvocationID",
];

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
    /// Published before invoking the manager. Old claimed records were already ambiguous.
    #[serde(alias = "claimed")]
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
    pub(crate) fn claim(ack: &str) -> Self {
        Self::Claimed {
            claim: description(ack),
        }
    }

    pub(crate) fn submitting(ack: &str) -> Self {
        Self::Submitting {
            claim: description(ack),
        }
    }

    pub(crate) fn unverified(&self) -> bool {
        matches!(self, Self::Unverified)
    }

    fn inactive_owned_record(&self, output: &str) -> bool {
        let Self::Owned {
            invocation, inode, ..
        } = self
        else {
            return false;
        };
        property(output, "ActiveState") == Some("inactive")
            && property(output, "Job") == Some("")
            && property(output, "InvocationID") == Some(invocation)
            && property(output, "ControlGroupId").and_then(|id| id.parse().ok()) == Some(*inode)
    }

    fn inactive_created_record(&self, output: &str) -> bool {
        let Self::Created { claim } = self else {
            return false;
        };
        property(output, "Description") == Some(claim)
            && property(output, "LoadState") == Some("loaded")
            && property(output, "ActiveState") == Some("inactive")
            && property(output, "Job") == Some("")
            && property(output, "ControlGroup") == Some("")
    }

    pub(crate) fn pin(&self, dir: &Path) -> Result<OwnedFd, String> {
        self.pin_if_present(dir)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("{} disappeared before pinning", dir.display()))
    }

    pub(crate) fn pin_if_present(&self, dir: &Path) -> io::Result<Option<OwnedFd>> {
        let Self::Owned { device, inode, .. } = self else {
            return Err(io::Error::other(
                "no verified creation record for the slice",
            ));
        };
        let expected = (*device, *inode);
        pin::inspect(dir, move |fd| {
            let stat = rustix::fs::fstat(&fd)?;
            if (stat.st_dev, stat.st_ino) != expected {
                return Err(io::Error::other("the cgroup no longer belongs to this run"));
            }
            Ok(fd)
        })
    }

    /// Dispose of the invocation using the same descriptor that this record pinned for settle.
    /// After a failed manager call, `stopped` ends the wait for collection.
    pub(crate) fn stop_pinned(
        &self,
        group: OwnedFd,
        stopped: &dyn Fn() -> bool,
    ) -> Result<(), RetirementError> {
        let Self::Owned { invocation, .. } = self else {
            return Err(RetirementError::new(
                RetirementStage::Pin,
                "the slice has no verified invocation",
            ));
        };
        retire::pinned_unless(group, invocation, client::deadline(), true, stopped)
    }
}

pub(crate) fn description(ack: &str) -> String {
    format!("fast-gate launch {ack}")
}

impl Slice {
    pub(crate) fn create(
        &self,
        ack: &str,
        bytes: u64,
        weight: u32,
    ) -> Result<SliceOwnership, RunError> {
        self.create_with_client(user_command("busctl"), ack, bytes, weight)
    }

    pub(crate) fn create_with_client(
        &self,
        cmd: std::process::Command,
        ack: &str,
        bytes: u64,
        weight: u32,
    ) -> Result<SliceOwnership, RunError> {
        self.create_budgeted(cmd, ack, bytes, weight, None, MemoryHigh::Unlimited)
    }

    pub(crate) fn create_tool(
        &self,
        ack: &str,
        bytes: u64,
        weight: u32,
        threads: u32,
    ) -> Result<SliceOwnership, RunError> {
        self.create_budgeted(
            user_command("busctl"),
            ack,
            bytes,
            weight,
            Some(threads),
            MemoryHigh::Unlimited,
        )
    }

    pub(crate) fn create_gate(
        &self,
        ack: &str,
        bytes: u64,
        weight: u32,
    ) -> Result<SliceOwnership, RunError> {
        self.create_budgeted(
            user_command("busctl"),
            ack,
            bytes,
            weight,
            None,
            MemoryHigh::Gate,
        )
    }

    fn create_budgeted(
        &self,
        mut cmd: std::process::Command,
        ack: &str,
        bytes: u64,
        weight: u32,
        threads: Option<u32>,
        memory_high: MemoryHigh,
    ) -> Result<SliceOwnership, RunError> {
        let deadline = client::deadline();
        let claim = description(ack);
        let quota = threads.map(|threads| (u64::from(threads) * 1_000_000).to_string());
        let weight = weight.to_string();
        let memory_high = memory_high.property(bytes).to_string();
        let bytes = bytes.to_string();
        let pressure = pressure_scale().to_string();
        let mut properties = vec![
            ["Description", "s", &claim],
            ["CPUWeight", "t", &weight],
            ["MemoryMax", "t", &bytes],
            ["MemoryHigh", "t", &memory_high],
            ["MemorySwapMax", "t", "0"],
            ["MemoryAccounting", "b", "true"],
            ["TasksAccounting", "b", "true"],
            ["ManagedOOMMemoryPressure", "s", "kill"],
            ["ManagedOOMMemoryPressureLimit", "u", &pressure],
        ];
        if let Some(quota) = quota.as_deref() {
            properties.push(["CPUQuotaPerSecUSec", "t", quota]);
        }
        // Use the same manager runtime as systemd-run. The caller's bus belongs to the payload.
        fastgate_process::client::plain_busctl_stderr(&mut cmd);
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS")
            .args([
                "--user",
                &busctl_timeout(deadline),
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                &self.name,
                "fail",
                &properties.len().to_string(),
            ])
            .args(properties.iter().flatten())
            .arg("0");
        let (status, stderr) = run_tracked_until(&mut cmd, Capture::Stderr, deadline)?;
        submission::outcome(status, &stderr, &self.name, &properties)?;
        Ok(SliceOwnership::Created { claim })
    }

    /// A successful create queues the unit's job. Verify the realized cgroup once the launcher
    /// is placed, or when the starter settles a failed placement.
    pub(crate) fn bind_ownership(&self, owned: &SliceOwnership) -> Result<SliceOwnership, String> {
        self.bind_pinned(owned).map(|(bound, _)| bound)
    }

    pub(crate) fn bind_pinned(
        &self,
        owned: &SliceOwnership,
    ) -> Result<(SliceOwnership, OwnedFd), String> {
        match owned {
            SliceOwnership::Owned { .. } => {
                let held = owned.pin(&self.dir)?;
                Ok((owned.clone(), held))
            }
            SliceOwnership::Submitting { claim } | SliceOwnership::Created { claim } => self
                .created(claim)?
                .ok_or_else(|| format!("systemd did not realize the owned slice {}", self.name)),
            SliceOwnership::Claimed { .. } | SliceOwnership::Unverified => {
                Err("the slice has no creation receipt".into())
            }
        }
    }

    /// A successful submission can leave a start job queued ahead of cgroup realization.
    /// Wait inside the same budget before deciding whether an unstarted slice can retire.
    pub(crate) fn unstarted_ownership(
        &self,
        owned: &SliceOwnership,
    ) -> Result<Option<SliceOwnership>, String> {
        let SliceOwnership::Created { claim } = owned else {
            return self.bind_ownership(owned).map(Some);
        };
        let deadline = client::deadline();
        crate::bounded_io::within(Some(deadline), || {
            let mut fields = CREATED_PROPERTIES.to_vec();
            fields.extend(["LoadState", "ActiveState", "Job"]);
            loop {
                let output = super::oom::properties(&self.name, &fields)?;
                if (inactive_without_job(&output) || owned.inactive_created_record(&output))
                    && super::missing(&self.dir)
                {
                    return Ok(None);
                }
                if property(&output, "Description") != Some(claim) {
                    return Err(format!(
                        "systemd reported a different owner for {}",
                        self.name
                    ));
                }
                let group_id = property(&output, "ControlGroupId")
                    .and_then(|id| id.parse::<u64>().ok())
                    .unwrap_or(0);
                if group_id != 0
                    && let Some((bound, _)) = self.created_from(claim, &output)?
                {
                    return Ok(Some(bound));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(format!(
                        "systemd did not realize the owned slice {}",
                        self.name
                    ));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(20)));
            }
        })
    }

    fn created(&self, claim: &str) -> Result<Option<(SliceOwnership, OwnedFd)>, String> {
        let output = super::oom::properties(&self.name, CREATED_PROPERTIES)?;
        self.created_from(claim, &output)
    }

    fn created_from(
        &self,
        claim: &str,
        output: &str,
    ) -> Result<Option<(SliceOwnership, OwnedFd)>, String> {
        if property(output, "Description") != Some(claim) {
            return Err(format!(
                "systemd reported a different owner for {}",
                self.name
            ));
        }
        let Some(invocation) = property(output, "InvocationID").filter(|id| valid_invocation(id))
        else {
            return Ok(None);
        };
        if property(output, "ControlGroup")
            .map(crate::machine::cgroup_dir)
            .as_deref()
            != Some(&self.dir)
        {
            return Ok(None);
        }
        let group_id = property(output, "ControlGroupId").map(str::to_owned);
        let invocation = invocation.to_owned();
        pin::inspect(&self.dir, move |fd| {
            let stat = cgroup::verify_id(&fd, group_id.as_deref()).map_err(io::Error::other)?;
            Ok((
                SliceOwnership::Owned {
                    device: stat.st_dev,
                    inode: stat.st_ino,
                    invocation,
                },
                fd,
            ))
        })
        .map_err(|e| e.to_string())
    }

    pub(crate) fn stop_owned(
        &self,
        owned: &SliceOwnership,
        now: bool,
    ) -> Result<(), RetirementError> {
        self.stop_with(owned, now, retire::pinned)
    }

    /// Read-only evidence that this confirmed creation has already retired.
    pub(crate) fn created_gone(&self, owned: &SliceOwnership, ack: &str) -> bool {
        if !matches!(owned, SliceOwnership::Created { claim } if *claim == description(ack)) {
            return false;
        }
        self.retirement_properties().is_ok_and(|output| {
            (inactive_without_job(&output) || owned.inactive_created_record(&output))
                && self.cgroup_missing().is_ok_and(|missing| missing)
        })
    }

    #[cfg(test)]
    pub(crate) fn stop_owned_after_pin(
        &self,
        owned: &SliceOwnership,
        after_pin: impl FnOnce(),
    ) -> Result<(), RetirementError> {
        self.stop_with(owned, true, |group, invocation, deadline, wait| {
            after_pin();
            retire::pinned(group, invocation, deadline, wait)
        })
    }

    fn stop_with(
        &self,
        owned: &SliceOwnership,
        now: bool,
        retire: impl FnOnce(OwnedFd, &str, Instant, bool) -> Result<(), RetirementError>,
    ) -> Result<(), RetirementError> {
        if matches!(owned, SliceOwnership::Claimed { .. }) {
            return Ok(());
        }
        let deadline = client::deadline();
        crate::bounded_io::within(Some(deadline), || {
            let output = self
                .retirement_properties()
                .map_err(|why| RetirementError::new(RetirementStage::ManagerQuery, why))?;
            self.stop_from(owned, &output, deadline, now, retire)
        })
    }

    fn retirement_properties(&self) -> Result<String, String> {
        let mut fields = CREATED_PROPERTIES.to_vec();
        fields.extend(["LoadState", "ActiveState", "Job"]);
        super::oom::properties(&self.name, &fields)
    }

    fn stop_from(
        &self,
        owned: &SliceOwnership,
        output: &str,
        deadline: Instant,
        now: bool,
        retire: impl FnOnce(OwnedFd, &str, Instant, bool) -> Result<(), RetirementError>,
    ) -> Result<(), RetirementError> {
        let unsettled = matches!(owned, SliceOwnership::Submitting { .. });
        if inactive_without_job(output) {
            if unsettled || owned.unverified() {
                return Err(RetirementError::new(
                    RetirementStage::Submission,
                    "an absent unit does not settle an unproved submission",
                ));
            }
            return if self.cgroup_missing()? {
                Ok(())
            } else {
                Err(RetirementError::new(
                    RetirementStage::UnlinkWait,
                    "the cgroup is still linked",
                ))
            };
        }
        // A failed descendant can make systemd keep the stopped slice and its last IDs.
        if (owned.inactive_owned_record(output) || owned.inactive_created_record(output))
            && self.cgroup_missing()?
        {
            return Ok(());
        }
        let (SliceOwnership::Owned { invocation, .. }, group) = self.pin_for_stop(owned, output)?
        else {
            return Err(RetirementError::new(
                RetirementStage::Pin,
                "the manager did not bind the slice to an invocation",
            ));
        };
        // A lost create reply needs positive evidence of retirement before dropping the claim.
        retire(group, &invocation, deadline, !now || unsettled)
    }

    fn cgroup_missing(&self) -> Result<bool, RetirementError> {
        crate::bounded_io::missing(&self.dir)
            .map_err(|why| RetirementError::new(RetirementStage::UnlinkRead, why.to_string()))
    }

    fn pin_for_stop(
        &self,
        owned: &SliceOwnership,
        output: &str,
    ) -> Result<(SliceOwnership, OwnedFd), RetirementError> {
        match owned {
            SliceOwnership::Claimed { .. } | SliceOwnership::Unverified => {
                Err(RetirementError::new(
                    RetirementStage::Submission,
                    "there is no verified create claim",
                ))
            }
            SliceOwnership::Submitting { claim } | SliceOwnership::Created { claim } => self
                .created_from(claim, output)
                .map_err(|why| RetirementError::new(RetirementStage::Pin, why))?
                .ok_or_else(|| {
                    RetirementError::new(
                        RetirementStage::Pin,
                        "the manager did not identify the cgroup created for this claim",
                    )
                }),
            SliceOwnership::Owned { invocation, .. } => {
                if property(output, "InvocationID") != Some(invocation) {
                    return Err(RetirementError::new(
                        RetirementStage::Pin,
                        "the manager reported a different invocation",
                    ));
                }
                let pin = owned
                    .pin(&self.dir)
                    .map_err(|why| RetirementError::new(RetirementStage::Pin, why))?;
                Ok((owned.clone(), pin))
            }
        }
    }
}

fn pressure_scale() -> u32 {
    // systemd stores ManagedOOMMemoryPressureLimit on the full uint32 scale.
    (u64::from(u32::MAX) * 40 / 100) as u32
}

#[cfg(test)]
mod tests;
