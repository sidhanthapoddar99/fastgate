//! The macOS producer home: a target's producers as process groups in the run's session. A group's
//! placement is part of its spawn, so the queue's checks run before it; its leader is kept unreaped
//! until the group is shown empty; a kill freezes every member before it kills them; the peak is
//! the largest footprint sampled, a lower bound; no CPU time or writes are counted.

use super::super::{Cpu, Exited, Gate, Placement, Producer, Retired, Sample, Sharing, Spec};
use super::HomeOs;
use crate::capabilities::Kind;
use crate::isolation::Unit;
use crate::isolation::darwin::producer::Groups;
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
        Self {
            groups: Groups::new(None, grace),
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
        spec: &Spec<'_>,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let started = self.groups.start(spec, gate)?;
        Ok(Producer {
            leader: started.leader.into(),
            out: started
                .stdout
                .map(|s| Box::new(s) as crate::producer::Stream),
            err: started
                .stderr
                .map(|s| Box::new(s) as crate::producer::Stream),
        })
    }

    pub(super) fn kill(&self) -> Result<(), String> {
        self.groups.kill()
    }

    /// Asks every group to end, then ends hard what is not shown empty within `grace`.
    pub(super) fn end(&self, grace: Duration) -> Result<(), String> {
        self.groups.end(grace)
    }

    /// Each group is its own unit, shown empty on its own, so a case that shares the run's tree
    /// retires the same way as a producer that owns it.
    pub(super) fn retire(&self, exited: Vec<Exited>, _sharing: Sharing) -> Retired {
        self.groups.retire(exited)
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

    /// A case's process group is stopped through its tracked members and shown empty by its
    /// census, so cases may start.
    pub(super) fn authorize_cases(&self, _lease: Option<&Unit>) -> Result<(), String> {
        Ok(())
    }
}
