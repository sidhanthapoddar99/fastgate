//! The calls a run makes on a home to start, retire and measure its producers in the run's own
//! order, here where no cgroup slice holds a target: the home's own unit places each producer,
//! nothing composes startup words around it, and its retirement is the arm's own proof. Every
//! platform offers the same calls.

use super::super::{Cpu, Exited, Gate, Producer, Sharing, Spec};
use super::{ComposeFault, Composed, Home, HomeOs, Settled};
use crate::capabilities::Kind;
use crate::isolation::HoldEvidence;
use crate::process::{Retire, owned, writes::Window};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// A target's cgroup slice, which no target has here.
pub enum Slice {}

impl Slice {
    pub fn peak_bytes(&self) -> Option<u64> {
        match *self {}
    }

    pub fn case(&self, _index: usize, _deadline: std::time::Instant) -> Result<Slice, String> {
        match *self {}
    }
}

/// Whether a target's cases may run beside each other: every launcher's own unit holds its
/// case's tree apart here.
pub fn cases_apart(slice: Option<&Slice>) -> bool {
    if let Some(slice) = slice {
        match *slice {}
    }
    true
}

/// No slice counts a target's CPU here.
pub fn slice_cpu(slice: Option<&Slice>) -> Cpu {
    match slice {
        Some(slice) => match *slice {},
        None => Cpu::Unknown,
    }
}

impl Home {
    /// A home of its own, for a launcher that no run unit holds.
    pub fn own(slice: Option<Slice>, grace: Duration) -> Home {
        if let Some(slice) = slice {
            match slice {}
        }
        #[cfg(windows)]
        return Home {
            os: HomeOs::Job(super::windows::JobHome::own(grace)),
        };
        #[cfg(target_os = "macos")]
        return Home {
            os: HomeOs::Darwin(super::macos::DarwinHome::new(grace)),
        };
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = grace;
            unreachable!("a build with no producer home has no launcher")
        }
    }

    /// The units here keep no kill evidence of their own to hold.
    pub fn holding(self, _hold: Option<HoldEvidence>) -> Home {
        self
    }

    /// No producer here runs in a cgroup slice.
    pub fn scoped(&self) -> bool {
        false
    }

    pub fn kind(&self) -> Kind {
        match &self.os {
            #[cfg(windows)]
            HomeOs::Job(_) => Kind::Job,
            #[cfg(target_os = "macos")]
            HomeOs::Darwin(_) => Kind::Darwin,
        }
    }

    pub fn slice(&self) -> Option<Arc<Slice>> {
        None
    }

    pub fn slice_name(&self) -> Option<&str> {
        None
    }

    /// No cgroup folder charges the home's writes.
    pub fn locate(&self) -> Option<PathBuf> {
        None
    }

    /// The producer's own words and settings: nothing starts before it, because its home places
    /// it before its first instruction.
    pub fn compose(&self, spec: &Spec<'_>) -> Result<Composed, ComposeFault> {
        Ok(Composed {
            words: spec.argv.to_vec(),
            environment: spec.env.clone(),
            removed: spec.removed.to_vec(),
            isolated: spec.isolated,
        })
    }

    pub fn start_composed(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
        _hold: Option<HoldEvidence>,
    ) -> fastgate_diag::Result<Producer> {
        let spec = Spec {
            argv: &composed.words,
            env: composed.environment.clone(),
            unexported: &[],
            removed: &composed.removed,
            isolated: composed.isolated,
            cwd,
            marker: PathBuf::new(),
        };
        self.start(&spec, gate)
    }

    /// Reaps `exited` and proves the home empty by the arm's own proof; no charge window bounds it.
    pub fn settle(&self, exited: Vec<Exited>, sharing: Sharing, _window: &Window) -> Settled {
        let retired = self.retire(exited, sharing);
        Settled {
            reaped: retired.retire != Retire::Unknown,
            retire: retired.retire,
            faults: retired.fault.into_iter().collect(),
        }
    }

    /// Blocks later launches when retirement is unknown; no unit here keeps kill evidence to read.
    pub fn conclude(&self, retire: Retire) -> Vec<String> {
        if retire == Retire::Unknown {
            owned::block_launches();
        }
        Vec::new()
    }

    /// A producer placed before its first instruction runs its workload from its start.
    pub fn workload_observed(&self, _pid: u32, _marker: &Path) -> bool {
        true
    }
}
