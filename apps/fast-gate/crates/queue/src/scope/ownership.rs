//! A planned name carries no authority. The manager must create the unit and the cgroup must
//! still be the one it created before fast-gate reads it as evidence or acts on it.

use super::{Slice, client, high_for, quiet_until, user_command};
use fast_gate_process::cgroup;
use fast_gate_process::client::{busctl_timeout, property, valid_invocation};
use rustix::fd::OwnedFd;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::Instant;

mod pin;
mod retire;
#[cfg(test)]
pub(crate) use pin::with_stalled_pin;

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
    /// Published before submission. A missing unit may still appear on this boot.
    Claimed {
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

    pub(crate) fn unverified(&self) -> bool {
        matches!(self, Self::Unverified)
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
    ) -> Result<SliceOwnership, String> {
        let mut cmd = user_command("busctl");
        let deadline = client::deadline();
        // Use the same manager runtime as systemd-run. A caller's bus setting belongs to its
        // payload and cannot redirect the authority creating or probing our units.
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS").args([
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
            "9",
            "Description",
            "s",
            &description(ack),
            "CPUWeight",
            "t",
            &weight.to_string(),
            "MemoryMax",
            "t",
            &bytes.to_string(),
            "MemoryHigh",
            "t",
            &high_for(bytes).to_string(),
            "MemorySwapMax",
            "t",
            "0",
            "MemoryAccounting",
            "b",
            "true",
            "TasksAccounting",
            "b",
            "true",
            "ManagedOOMMemoryPressure",
            "s",
            "kill",
            "ManagedOOMMemoryPressureLimit",
            "u",
            &pressure_scale().to_string(),
            "0",
        ]);
        if !quiet_until(&mut cmd, deadline) {
            return Err(format!(
                "systemd could not create a new owned slice {}",
                self.name
            ));
        }
        Ok(SliceOwnership::Created {
            claim: description(ack),
        })
    }

    /// A successful create queues the unit's job. Verify the realized cgroup once the launcher
    /// is placed, or when the starter settles a failed placement.
    pub(crate) fn bind_ownership(&self, owned: &SliceOwnership) -> Result<SliceOwnership, String> {
        match owned {
            SliceOwnership::Owned { .. } => {
                let _held = owned.pin(&self.dir)?;
                Ok(owned.clone())
            }
            SliceOwnership::Claimed { claim } | SliceOwnership::Created { claim } => self
                .created(claim)?
                .map(|(owned, _pin)| owned)
                .ok_or_else(|| format!("systemd did not realize the owned slice {}", self.name)),
            SliceOwnership::Unverified => Err("the slice has no creation receipt".into()),
        }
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

    pub(crate) fn stop_owned(&self, owned: &SliceOwnership, now: bool) -> bool {
        self.stop_with(owned, now, retire::pinned)
    }

    fn stop_with(
        &self,
        owned: &SliceOwnership,
        now: bool,
        retire: impl FnOnce(OwnedFd, &str, Instant, bool) -> bool,
    ) -> bool {
        let deadline = client::deadline();
        crate::bounded_io::within(Some(deadline), || {
            let mut fields = CREATED_PROPERTIES.to_vec();
            fields.extend(["LoadState", "ActiveState", "Job"]);
            let Ok(output) = super::oom::properties(&self.name, &fields) else {
                return false;
            };
            let unsettled = matches!(owned, SliceOwnership::Claimed { .. });
            if inactive_without_job(&output) {
                return !unsettled && super::missing(&self.dir);
            }
            let Some((SliceOwnership::Owned { invocation, .. }, group)) =
                self.pin_for_stop(owned, &output)
            else {
                return false;
            };
            // A lost create reply needs positive evidence of retirement before dropping the claim.
            retire(group, &invocation, deadline, !now || unsettled)
        })
    }

    fn pin_for_stop(
        &self,
        owned: &SliceOwnership,
        output: &str,
    ) -> Option<(SliceOwnership, OwnedFd)> {
        match owned {
            SliceOwnership::Unverified => None,
            SliceOwnership::Claimed { claim } | SliceOwnership::Created { claim } => {
                self.created_from(claim, output).ok().flatten()
            }
            SliceOwnership::Owned { invocation, .. } => {
                if property(output, "InvocationID") != Some(invocation) {
                    return None;
                }
                owned.pin(&self.dir).ok().map(|fd| (owned.clone(), fd))
            }
        }
    }
}

fn inactive_without_job(output: &str) -> bool {
    property(output, "LoadState") == Some("not-found")
        || (property(output, "ActiveState") == Some("inactive")
            && property(output, "Job") == Some("")
            && property(output, "InvocationID") == Some("")
            && property(output, "ControlGroupId") == Some("0"))
}

fn pressure_scale() -> u32 {
    // systemd stores ManagedOOMMemoryPressureLimit on the full uint32 scale.
    (u64::from(u32::MAX) * 40 / 100) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn an_inactive_slice_placeholder_proves_no_unit_only_without_a_job_or_cgroup() {
        let inactive = "LoadState=loaded\nActiveState=inactive\nInvocationID=\nControlGroupId=0\n";
        assert!(inactive_without_job(&format!("{inactive}Job=\n")));
        assert!(!inactive_without_job(&format!("{inactive}Job=813\n")));
        assert!(!inactive_without_job(inactive));
        assert!(!inactive_without_job(
            &format!("{inactive}Job=\n").replace("ControlGroupId=0", "ControlGroupId=90")
        ));
    }

    fn bind_live(slice: &Slice, created: &SliceOwnership) -> SliceOwnership {
        let end = client::deadline();
        loop {
            if let Ok(bound) = slice.bind_ownership(created) {
                return bound;
            }
            assert!(
                std::time::Instant::now() < end,
                "the unit did not become active"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    #[test]
    fn first_bind_refuses_a_replacement_after_reading_manager_properties() {
        use crate::store::{LaunchRecord, Presence};

        if !super::super::available() {
            return;
        }
        let slice = Slice::for_run(&crate::model::RunId::new("monitor-replaced").expect("run ID"));
        let first = slice.create("first", 256 << 20, 100).expect("first unit");
        let first_bound = bind_live(&slice, &first);
        let _old = first_bound.pin(&slice.dir).expect("hold the first inode");
        let stale = super::super::oom::properties(&slice.name, CREATED_PROPERTIES)
            .expect("original manager fields");
        assert!(slice.stop_owned(&first_bound, false), "retire first unit");
        let second = slice.create("second", 256 << 20, 100).expect("replacement");
        let second_bound = bind_live(&slice, &second);
        let result = slice.created_from(&description("first"), &stale);
        let mut record = LaunchRecord::admitted();
        record.slice_dir = Some(slice.dir());
        record.slice_ownership = first;
        let before_first_bind = record.presence();
        record.slice_ownership = first_bound;
        let after_first_bind = record.presence();
        assert!(slice.stop_owned(&second_bound, false), "retire replacement");

        assert!(matches!(result, Err(why) if why.contains("changed before pinning")));
        assert!(matches!(before_first_bind, Presence::Unknown(_)));
        assert!(matches!(after_first_bind, Presence::Unknown(_)));
    }

    #[test]
    fn a_replacement_after_the_stop_pin_keeps_its_payload() {
        if !super::super::available() {
            return;
        }
        let slice =
            Slice::for_run(&crate::model::RunId::new("monitor-stop-replaced").expect("run ID"));
        let old = slice
            .create("before-stop", 256 << 20, 100)
            .expect("first unit");
        let old = bind_live(&slice, &old);
        assert!(
            slice.stop_with(&old, false, |pin, invocation, deadline, wait| {
                // Simulate an independent stop and name reuse after production has pinned the old tree.
                let (active, mut payload) = replace_for_stop_test(&slice);
                let retired = retire::pinned(pin, invocation, deadline, wait);
                let old_invocation_absent =
                    fast_gate_process::process::scope::collect_invocation(invocation, deadline)
                        .is_err();
                let alive = payload.try_wait().expect("payload status").is_none();
                let stopped = slice.stop_owned(&active, false);
                if !stopped {
                    let _ = payload.kill();
                }
                let _ = payload.wait();
                assert!(
                    old_invocation_absent,
                    "the old invocation must not address the replacement"
                );
                assert!(alive, "the stale stop left the replacement running");
                assert!(stopped, "the verified replacement can retire normally");
                retired
            })
        );
    }

    fn replace_for_stop_test(slice: &Slice) -> (SliceOwnership, std::process::Child) {
        use fast_gate_process::client::{Capture, run};
        let (status, _) = run(
            user_command("systemctl").args(["--user", "stop", "--", &slice.name]),
            Capture::None,
            Duration::from_secs(5),
        )
        .expect("stop fixture's first unit");
        assert!(status.success());
        let new = slice
            .create("after-stop", 256 << 20, 100)
            .expect("replacement");
        let active = bind_live(slice, &new);
        let payload = slice
            .command(&["/bin/sleep".into(), "30".into()], None)
            .spawn()
            .expect("replacement payload");
        let end = Instant::now() + Duration::from_secs(5);
        while crate::store::populated(&slice.dir) != Ok(true) {
            assert!(Instant::now() < end, "replacement never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        (active, payload)
    }

    #[test]
    fn a_collision_leaves_the_preexisting_slice_policy_and_identity_intact() {
        if !super::super::available() {
            return;
        }
        let slice = Slice::for_run(&crate::model::RunId::new("monitor-collision").expect("run ID"));
        let first = slice
            .create("first-creation", 256 << 20, 100)
            .expect("first unit");
        let newer = slice.create("conflicting-creation", 64 << 20, 10);
        let initial = bind_live(&slice, &first);
        let after = slice.bind_ownership(&first);
        let max = super::super::read_memory_limit(&slice.dir, "memory.max");
        let stopped = slice.stop_owned(&first, false);
        assert!(newer.is_err(), "duplicate creation succeeded");
        assert_eq!(after.expect("original owner"), initial);
        assert_eq!(max, Ok(256 << 20));
        assert!(stopped, "the original unit could not be stopped");
    }
}
