//! The macOS producer home: a target's producers as process groups in the run's session. A group's
//! placement is part of its spawn, so the queue's checks run before it; its leader is kept unreaped
//! until the group is shown empty; a kill freezes every member before it kills them; the peak is
//! the largest footprint sampled, a lower bound; no CPU time or writes are counted.

use super::super::{Cpu, Exited, Gate, Placement, Producer, Retired, Sample, Sharing};
use super::{Composed, HomeOs};
use crate::capabilities::Kind;
use crate::isolation::Unit;
use crate::isolation::darwin::producer::Groups;
use crate::isolation::darwin::trail::Trail;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct DarwinHome {
    groups: Groups,
    grace: Duration,
}

impl From<DarwinHome> for HomeOs {
    fn from(home: DarwinHome) -> Self {
        HomeOs::Darwin(home)
    }
}

impl DarwinHome {
    /// A home in the run's session. The lease's policer, in the launcher that leads the session,
    /// holds the memory budget across every target, so a target's groups police none of their own.
    pub(super) fn target(
        run: &Unit,
        _index: usize,
        _part: Option<usize>,
        grace: Duration,
    ) -> Option<Self> {
        (run.kind() == Kind::Darwin).then(|| Self::new(grace))
    }

    pub(super) fn new(grace: Duration) -> Self {
        Self::noted(None, grace, None)
    }

    /// Groups policed to `budget` each, whose processes `trail` names for a later process.
    pub(super) fn noted(budget: Option<u64>, grace: Duration, trail: Option<Arc<Trail>>) -> Self {
        Self {
            groups: Groups::new(budget, grace).noted_in(trail),
            grace,
        }
    }

    /// A case's home: groups of its own in the same session.
    pub(super) fn case(&self, _index: usize, _deadline: Instant) -> Result<Self, String> {
        Ok(Self::new(self.grace))
    }

    pub(super) fn placement(&self) -> Placement {
        Placement::Atomic
    }

    pub(super) fn start(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let started = self.groups.start(composed, cwd, gate)?;
        Ok(Producer {
            leader: started.leader.into(),
            out: started
                .stdout
                .map(|s| Box::new(s) as crate::producer::Stream),
            err: started
                .stderr
                .map(|s| Box::new(s) as crate::producer::Stream),
            placing: std::time::Duration::ZERO,
        })
    }

    pub(super) fn kill(&self) -> Result<(), String> {
        self.groups.kill()
    }

    /// Sends `SIGTERM` once to each held leader process; returns `false` on delivery failure so
    /// the caller escalates to the whole-tree hard kill.
    pub(super) fn request_polite_stop(&self) -> bool {
        self.groups.signal_leaders_polite().is_ok()
    }

    /// Each group is its own unit, shown empty on its own, so a case that shares the run's tree
    /// retires the same way as a producer that owns it.
    pub(super) fn retire(&self, exited: Vec<Exited>, _sharing: Sharing) -> Retired {
        self.groups.retire(exited)
    }

    pub(super) fn retire_within(
        &self,
        exited: Vec<Exited>,
        _sharing: Sharing,
        grace: Duration,
    ) -> Retired {
        self.groups.retire_within(exited, grace)
    }

    pub(super) fn sample(&self) -> Sample {
        Sample {
            peak_bytes: self.groups.peak(),
            writes: None,
        }
    }

    /// No safe call gives a tree's CPU time here: a member that launchd reaped takes its own away.
    pub(super) fn cpu(&self) -> Cpu {
        Cpu::Unknown
    }
}
