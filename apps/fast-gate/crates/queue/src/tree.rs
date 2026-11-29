//! Whether a run's process tree has exited, for anything that reclaims what a run left, such as
//! the test database broker's copies.
//!
//! A lease is held open by every process the run started, so its lock is the run's process tree:
//! locked while any of them lives, unlocked once the last one exits.

use crate::model::RunId;
use crate::store::{Liveness, Store, liveness};
use serde::Serialize;

/// What is known about a run's process tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TreeState {
    /// A process of the run still holds its lease.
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
        match liveness(&self.dir("leases").join(&name))? {
            Liveness::Alive => return Ok(TreeState::Running),
            Liveness::Dead => return Ok(TreeState::Exited),
            Liveness::Gone => {}
        }
        if self.dir("retired").join(&name).exists() {
            return Ok(TreeState::Exited);
        }
        // A lease may move to `retired/` between the two looks.
        match liveness(&self.dir("leases").join(&name))? {
            Liveness::Alive => Ok(TreeState::Running),
            Liveness::Dead => Ok(TreeState::Exited),
            Liveness::Gone if self.dir("retired").join(&name).exists() => Ok(TreeState::Exited),
            Liveness::Gone => Ok(TreeState::Unknown),
        }
    }
}
