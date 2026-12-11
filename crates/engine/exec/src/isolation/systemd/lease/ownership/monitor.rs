//! Bind the launcher's slice and verify the pressure policy attributed to that invocation.

use super::super::oom::{properties, verify_monitor};
use super::{CREATED_PROPERTIES, OwnedFd, Slice, SliceOwnership, property};

impl Slice {
    /// Bind the monitor only when the same reply attributes the pressure policy to it.
    pub(in crate::isolation::systemd::lease) fn bind_launcher_monitor(
        &self,
        owned: &SliceOwnership,
    ) -> Result<(SliceOwnership, OwnedFd), String> {
        if matches!(
            owned,
            SliceOwnership::Claimed { .. } | SliceOwnership::Unverified
        ) {
            return Err("the slice has no creation receipt".into());
        }
        self.bind_launcher_from(owned, &self.launcher_properties()?)
    }

    pub(super) fn launcher_properties(&self) -> Result<String, String> {
        let mut fields = CREATED_PROPERTIES.to_vec();
        fields.extend(["ManagedOOMMemoryPressure", "ManagedOOMMemoryPressureLimit"]);
        properties(&self.name, &fields)
    }

    pub(super) fn bind_launcher_from(
        &self,
        owned: &SliceOwnership,
        output: &str,
    ) -> Result<(SliceOwnership, OwnedFd), String> {
        let bound = match owned {
            SliceOwnership::Owned { .. } => {
                if !self.sample_owner_matches(owned, output)?
                    || property(output, "ControlGroup")
                        .map(crate::isolation::systemd::cgroup::dir)
                        .as_deref()
                        != Some(&self.dir)
                {
                    return Err(format!(
                        "systemd did not identify the owned slice {}",
                        self.name
                    ));
                }
                (owned.clone(), owned.pin(&self.dir)?)
            }
            SliceOwnership::Submitting { claim } | SliceOwnership::Created { claim } => self
                .created_from(claim, output)?
                .ok_or_else(|| format!("systemd did not realize the owned slice {}", self.name))?,
            SliceOwnership::Claimed { .. } | SliceOwnership::Unverified => {
                return Err("the slice has no creation receipt".into());
            }
        };
        verify_monitor(&self.name, output)?;
        Ok(bound)
    }
}
