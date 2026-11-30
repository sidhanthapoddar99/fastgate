//! A planned name carries no authority. The manager must create the unit and the cgroup must
//! still be the one it created before fast-gate reads it as evidence or acts on it.

use super::{Slice, high_for, quiet, user_command};
use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::path::Path;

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
        let Self::Owned { device, inode, .. } = self else {
            return Err("no verified creation record for the slice".into());
        };
        let fd = pin(dir)?;
        if inode_of(&fd)? != (*device, *inode) {
            return Err(format!("{} no longer belongs to this run", dir.display()));
        }
        Ok(fd)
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
        // Use the same manager runtime as systemd-run. A caller's bus setting belongs to its
        // payload and cannot redirect the authority creating or probing our units.
        cmd.env_remove("DBUS_SESSION_BUS_ADDRESS").args([
            "--user",
            "--timeout=5s",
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
        if !quiet(&mut cmd) {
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
                .ok_or_else(|| format!("systemd did not realize the owned slice {}", self.name)),
            SliceOwnership::Unverified => Err("the slice has no creation receipt".into()),
        }
    }

    fn created(&self, claim: &str) -> Result<Option<SliceOwnership>, String> {
        let output =
            super::oom::properties(&self.name, &["Description", "ControlGroup", "InvocationID"])?;
        if property(&output, "Description") != Some(claim) {
            return Err(format!(
                "systemd reported a different owner for {}",
                self.name
            ));
        }
        let Some(invocation) = property(&output, "InvocationID").filter(|id| valid_invocation(id))
        else {
            return Ok(None);
        };
        if property(&output, "ControlGroup")
            .map(crate::machine::cgroup_dir)
            .as_deref()
            != Some(&self.dir)
        {
            return Ok(None);
        }
        let (device, inode) = inode_of(&pin(&self.dir)?)?;
        Ok(Some(SliceOwnership::Owned {
            device,
            inode,
            invocation: invocation.into(),
        }))
    }

    pub(crate) fn stop_owned(&self, owned: &SliceOwnership, now: bool) -> bool {
        let Ok(output) = super::oom::properties(
            &self.name,
            &["LoadState", "ActiveState", "InvocationID", "Description"],
        ) else {
            return false;
        };
        if property(&output, "LoadState") == Some("not-found") {
            return !matches!(owned, SliceOwnership::Claimed { .. }) && super::missing(&self.dir);
        }
        let _held = match owned {
            SliceOwnership::Unverified => return super::missing(&self.dir),
            SliceOwnership::Claimed { claim } | SliceOwnership::Created { claim } => {
                if property(&output, "Description") != Some(claim) {
                    return false;
                }
                // If activation was never completed, there is no cgroup to pin.
                if super::missing(&self.dir) {
                    None
                } else {
                    let Ok(bound) = self.bind_ownership(owned) else {
                        return false;
                    };
                    let Ok(fd) = bound.pin(&self.dir) else {
                        return false;
                    };
                    Some(fd)
                }
            }
            SliceOwnership::Owned { invocation, .. } => {
                if property(&output, "InvocationID") != Some(invocation) {
                    return false;
                }
                let Ok(fd) = owned.pin(&self.dir) else {
                    return false;
                };
                Some(fd)
            }
        };
        let mut cmd = user_command("systemctl");
        cmd.args(["--user", "stop"]);
        // For a claim with a lost reply, wait for positive stop evidence. A later
        // absence alone cannot distinguish a completed stop from a late create.
        if now && !matches!(owned, SliceOwnership::Claimed { .. }) {
            cmd.arg("--no-block");
        }
        quiet(cmd.args(["--", &self.name])) && (!now || super::missing(&self.dir))
    }
}

pub(super) fn property<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    output.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key == name).then_some(value)
    })
}

pub(super) fn valid_invocation(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && id.bytes().any(|b| b != b'0')
}

fn pressure_scale() -> u32 {
    // systemd stores ManagedOOMMemoryPressureLimit on the full uint32 scale.
    (u64::from(u32::MAX) * 40 / 100) as u32
}

fn pin(dir: &Path) -> Result<OwnedFd, String> {
    rustix::fs::open(
        dir,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("could not pin {}: {e}", dir.display()))
}

fn inode_of(fd: &OwnedFd) -> Result<(u64, u64), String> {
    let stat =
        rustix::fs::fstat(fd).map_err(|e| format!("could not read the pinned slice: {e}"))?;
    Ok((stat.st_dev, stat.st_ino))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let initial = loop {
            if let Ok(owned) = slice.bind_ownership(&first) {
                break owned;
            }
            assert!(
                std::time::Instant::now() < end,
                "the first unit did not become active"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        let after = slice.bind_ownership(&first);
        let max = super::super::read_memory_limit(&slice.dir, "memory.max");
        let stopped = slice.stop_owned(&first, false);
        assert!(newer.is_err(), "duplicate creation succeeded");
        assert_eq!(after.expect("original owner"), initial);
        assert_eq!(max, Ok(256 << 20));
        assert!(stopped, "the original unit could not be stopped");
    }
}
