//! Whether a run's process tree has exited, for anything that reclaims what a run left, such as
//! the test database broker's copies.
//!
//! It asks the same question admission does: a run lives while its lease is locked or its slice
//! holds a process, so a program that closes its descriptors still counts, and the broker never
//! reclaims what a live run uses. An empty slice with verified ownership stays unknown
//! until the slice is removed.

#[cfg(target_os = "linux")]
use crate::store::{Liveness, Store};
#[cfg(target_os = "linux")]
use fastgate_base::RunId;
use serde::Serialize;

/// What is known about a run's process tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TreeState {
    /// A process of the run still holds its lease, or its slice still holds a process.
    Running,
    /// Every process of the run has exited.
    Exited,
    /// Nothing is known: the queue holds no record of the run, which never took a lease here or
    /// ended more than a week ago, or something that tells could not be read. Nothing the run left
    /// may be reclaimed on this answer.
    Unknown,
}

#[cfg(target_os = "linux")]
impl Store {
    /// The state of `run`'s process tree. Anything that cannot be told, a lock, a launch record,
    /// the slice's `cgroup.events` or the retired folder, is `Unknown`, never `Exited`.
    pub fn tree(&self, run: &RunId) -> fastgate_diag::Result<TreeState> {
        let _admission = self.admission()?;
        self.check_pinned()?;
        if let Some(state) = self.retained_state(run)? {
            return Ok(state);
        }
        let name = format!("{run}.json");
        let lease = self.dir("leases").join(&name);
        let retired = self.dir("retired").join(&name);
        // A lease may move to `retired/` between the two looks, so a lease that is gone is looked
        // for twice.
        for _ in 0..2 {
            match self.lease_liveness(&lease) {
                Liveness::Alive => return Ok(TreeState::Running),
                Liveness::Dead => return Ok(TreeState::Exited),
                Liveness::Retiring | Liveness::Unknown(_) => return Ok(TreeState::Unknown),
                Liveness::Gone => {}
            }
            match std::fs::symlink_metadata(&retired) {
                Ok(_) => return Ok(TreeState::Exited),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Ok(TreeState::Unknown),
            }
        }
        Ok(TreeState::Unknown)
    }
}
