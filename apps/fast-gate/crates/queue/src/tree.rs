//! Whether a run's process tree has exited, for anything that reclaims what a run left, such as
//! the test database broker's copies.
//!
//! It asks the same question admission does: a run lives while its lease is locked or its slice
//! holds a process, so a program that closes its descriptors still counts, and the broker never
//! reclaims what a live run uses.

use crate::model::RunId;
use crate::store::{Liveness, Store};
use serde::Serialize;

/// What is known about a run's process tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TreeState {
    /// A process of the run still holds its lease, or its slice still holds a process.
    Running,
    /// Every process of the run has exited.
    Exited,
    /// The queue holds no record of the run: it never took a lease here, or it ended more than
    /// a week ago. Nothing is known, so nothing the run left may be reclaimed on this answer.
    Unknown,
}

impl Store {
    /// The state of `run`'s process tree.
    pub fn tree(&self, run: &RunId) -> fast_gate_diag::Result<TreeState> {
        let name = format!("{run}.json");
        match self.lease_liveness(&self.dir("leases").join(&name))? {
            Liveness::Alive => return Ok(TreeState::Running),
            Liveness::Dead => return Ok(TreeState::Exited),
            Liveness::Gone => {}
        }
        if self.dir("retired").join(&name).exists() {
            return Ok(TreeState::Exited);
        }
        // A lease may move to `retired/` between the two looks.
        match self.lease_liveness(&self.dir("leases").join(&name))? {
            Liveness::Alive => Ok(TreeState::Running),
            Liveness::Dead => Ok(TreeState::Exited),
            Liveness::Gone if self.dir("retired").join(&name).exists() => Ok(TreeState::Exited),
            Liveness::Gone => Ok(TreeState::Unknown),
        }
    }
}
