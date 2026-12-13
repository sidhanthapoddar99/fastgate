//! Settles a submission whose answer was lost, by asking systemd whether it holds the claimed name.
//! An accepted launch holds its name until nothing of it is left, and the manager holds one unit per
//! name. The question follows the launch on one bus, so a free name, or another owner's unit, proves
//! that the launch left nothing, as long as its client can send no more. The caller proves that.

use super::{Slice, SliceOwnership, client};
use crate::isolation::systemd::cgroup::manager::user_command;
use crate::isolation::systemd::cgroup::transient;
use crate::isolation::systemd::client::property;
use std::process::Command;

impl Slice {
    /// Settles the unproved launch that `claim` describes, and answers as
    /// [`Self::unstarted_ownership`] does: `None` once nothing of it is left, the bound slice that
    /// must still be stopped, or why the launch may yet start. The launch's client must be gone.
    pub fn settle_submission(&self, claim: &str) -> Result<Option<SliceOwnership>, String> {
        self.settle_with(user_command("busctl"), claim)
    }

    fn settle_with(&self, cmd: Command, claim: &str) -> Result<Option<SliceOwnership>, String> {
        if !transient::holds(cmd, client::deadline(), &self.name)? {
            return Ok(None);
        }
        self.settle_held(claim, &self.retirement_properties()?)
    }

    /// Settles a launch whose name systemd holds. Another owner's unit is never bound, and a queued
    /// job is not waited for.
    fn settle_held(&self, claim: &str, output: &str) -> Result<Option<SliceOwnership>, String> {
        let found = property(output, "Description")
            .ok_or_else(|| format!("systemd did not say who owns {}", self.name))?;
        let created = SliceOwnership::Created {
            claim: claim.to_owned(),
        };
        if found != claim || self.created_retired(&created, output) {
            return Ok(None);
        }
        match self.created_from(claim, output)? {
            Some((bound, _)) => Ok(Some(bound)),
            None => Err(format!("systemd still holds {} queued", self.name)),
        }
    }
}

#[cfg(test)]
mod tests;
