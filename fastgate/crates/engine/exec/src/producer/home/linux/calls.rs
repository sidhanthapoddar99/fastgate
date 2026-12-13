//! The calls a run makes on a home to start, retire and measure its producers in the run's own
//! order, here over a target's slice: the slice it measures, the words a start composes, and a
//! retirement split around the run's own charges. Every platform offers the same calls.

use super::super::super::texts::BAD_ISOLATED_NAME;
use super::super::super::{Cpu, Exited, Gate, Producer, Retired, Sharing, Spec};
use super::super::{ComposeFault, Composed, Home, HomeOs, Settled};
use super::LinuxHome;
use crate::capabilities::Kind;
use crate::isolation::HoldEvidence;
use crate::isolation::systemd::scope::{self, Slice};
use crate::process::owned;
use crate::process::{Retire, writes::Window};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

impl Home {
    /// The home of a target's slice, or with none the run's own groups.
    pub fn own(slice: Option<Slice>, grace: Duration) -> Home {
        Home {
            os: HomeOs::Linux(LinuxHome::new(slice.map(Arc::new), grace)),
        }
    }

    fn linux_arm(&self) -> &LinuxHome {
        match &self.os {
            HomeOs::Linux(home) => home,
            #[cfg(any(test, feature = "test-isolation"))]
            HomeOs::Fake(fake) => fake.linux(),
        }
    }

    /// Whether producers here run in a measured slice.
    pub fn scoped(&self) -> bool {
        self.linux_arm().slice.is_some()
    }

    /// The backend whose stop and retirement proof this home's cases rely on.
    pub fn kind(&self) -> Kind {
        match &self.os {
            HomeOs::Linux(home) if home.slice.is_some() => Kind::Systemd,
            HomeOs::Linux(_) => Kind::Group,
            #[cfg(any(test, feature = "test-isolation"))]
            HomeOs::Fake(fake) => fake.kind(),
        }
    }

    /// Whether producer `pid` reached its workload: the startup shell's own arguments name the
    /// marker, so a process that no longer carries them has run its exec.
    pub fn workload_observed(&self, pid: u32, marker: &Path) -> bool {
        scope::workload_observed(pid, marker)
    }

    /// The target's slice, for a reader on another thread.
    pub fn slice(&self) -> Option<Arc<Slice>> {
        self.linux_arm().slice.clone()
    }

    /// The slice's name, which a producer's settings carry so a wrapper can start a scope in it.
    pub fn slice_name(&self) -> Option<&str> {
        self.linux_arm()
            .slice
            .as_deref()
            .map(|slice| slice.name.as_str())
    }

    /// The folder whose counters charge the home's writes, read without its peak.
    pub fn locate(&self) -> Option<PathBuf> {
        self.linux_arm().locate()
    }

    /// The words and settings a producer starts with, in this order: the startup prefix, the
    /// variables a shell cannot export passed through `env`, then the wrap and the runner's argv.
    pub fn compose(&self, spec: &Spec<'_>) -> Result<Composed, ComposeFault> {
        match &self.os {
            HomeOs::Linux(home) => home.compose(spec),
            #[cfg(any(test, feature = "test-isolation"))]
            HomeOs::Fake(fake) => fake.compose(spec),
        }
    }

    /// Starts one producer, placed in this home before its workload runs.
    pub fn start(&self, spec: &Spec<'_>, gate: &mut Gate<'_>) -> fastgate_diag::Result<Producer> {
        fastgate_base::trace::observe_words(spec.argv);
        let composed = self.compose(spec).map_err(|fault| {
            let why = match fault {
                ComposeFault::InvalidIsolatedName => BAD_ISOLATED_NAME.to_owned(),
                ComposeFault::Prefix(why) => why,
            };
            if self.scoped() {
                crate::process::guard::unavailable(&why)
            } else {
                Diagnostic::error(&code::CANNOT_START, why).boxed()
            }
        })?;
        self.start_composed(&composed, spec.cwd, gate, None)
    }

    /// Starts a producer from words already composed for it, its units holding their evidence
    /// through `hold` when given.
    pub fn start_composed(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
        hold: Option<HoldEvidence>,
    ) -> fastgate_diag::Result<Producer> {
        match &self.os {
            HomeOs::Linux(home) => home.start_composed(composed, cwd, gate, hold),
            #[cfg(any(test, feature = "test-isolation"))]
            HomeOs::Fake(fake) => fake.start_composed(composed, cwd, gate),
        }
    }

    /// Reaps `exited`, then proves the home empty to its backend's bar. The waited-tree window
    /// closes before the units' evidence is read and a later launch is blocked.
    pub fn retire(&self, exited: Vec<Exited>, sharing: Sharing) -> Retired {
        let window = Window::open();
        let settled = self.settle(exited, sharing, &window);
        drop(window);
        let mut faults = settled.faults;
        faults.extend(self.conclude(settled.retire));
        Retired {
            retire: settled.retire,
            fault: (!faults.is_empty()).then(|| faults.join("; ")),
        }
    }

    /// Reaps `exited` and proves the home's tree retired, as the caller's waited-tree `window`
    /// allows: a retirement that reaps adopted children needs to be the only waiter.
    pub fn settle(&self, exited: Vec<Exited>, sharing: Sharing, window: &Window) -> Settled {
        match &self.os {
            HomeOs::Linux(home) => home.settle(exited, sharing, window),
            #[cfg(any(test, feature = "test-isolation"))]
            HomeOs::Fake(fake) => fake.settle(exited, sharing, window),
        }
    }

    /// Reads each producer's units' kill evidence, and blocks later launches when retirement is
    /// unknown. Called once the caller has charged what the retired tree wrote.
    pub fn conclude(&self, retire: Retire) -> Vec<String> {
        let faults = self.linux_arm().read_checks();
        if retire == Retire::Unknown {
            owned::block_launches();
        }
        faults
    }
}

/// Whether a target's cases may run beside each other: only a slice holds each case's tree apart
/// here, because without one every case shares the run's own process groups.
pub fn cases_apart(slice: Option<&Slice>) -> bool {
    slice.is_some()
}

/// The CPU counter of `slice` now, or unknown with no slice.
pub fn slice_cpu(slice: Option<&Slice>) -> Cpu {
    match slice.map(Slice::cpu_usec) {
        Some(Ok(Some(usec))) => Cpu::Usec(usec),
        Some(Ok(None)) => Cpu::Absent,
        None | Some(Err(_)) => Cpu::Unknown,
    }
}
