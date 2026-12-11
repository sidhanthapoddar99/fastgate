//! A target's producers in a Job of its own. The coordinator holds the Job's only handle, which
//! ends every process in it when closed, and the kernel nests the Job in the run's Job at its
//! first process. A case's Job nests in its target's. Each producer is created suspended inside
//! the Job, so it is placed before its first instruction; its tree is shown retired when the
//! kernel counts no process in the Job.

mod start;

use super::super::{Cpu, Exited, Gate, Placement, Producer, Retired, Sample, Sharing, Spec};
use super::HomeOs;
use crate::isolation::job::Driver;
use crate::isolation::job::producer::census;
use crate::isolation::spec::{Level, UnitName, UnitSpec};
use crate::isolation::stop::StopStep;
use crate::isolation::{Backend, Unit};
use crate::process::{Retire, owned};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long making a target's Job may take.
const MAKE: Duration = Duration::from_secs(10);

pub(crate) struct JobHome {
    /// The home's Job, or why it could not be made, so every start here refuses with the cause.
    unit: Result<Arc<Unit>, String>,
    /// A case home's target, whose Job the case's nests in.
    outer: Option<Arc<Unit>>,
    grace: Duration,
}

impl From<JobHome> for HomeOs {
    fn from(home: JobHome) -> Self {
        HomeOs::Job(home)
    }
}

/// Makes the Job of `level` inside `parent`'s. Nothing records a nested Job by name, so it is
/// recorded by no one; the parent's handle ends it with the run.
fn nested(parent: &Unit, level: Level, deadline: Instant) -> Result<Unit, String> {
    job(Some(parent), String::new(), level, deadline)
}

/// Makes a Job of `level`, inside `parent`'s when given. A Job with no parent is named for
/// `registration`, and the kernel nests it in the Job this process runs in, if any, at its first
/// process.
fn job(
    parent: Option<&Unit>,
    registration: String,
    level: Level,
    deadline: Instant,
) -> Result<Unit, String> {
    let spec = UnitSpec {
        name: UnitName {
            registration,
            level,
        },
        memory: None,
        memory_soft: None,
        swap_off: false,
        cpu: None,
        io_accounting: false,
        deadline,
    };
    Backend::Job(Driver)
        .create(parent, &spec, &|_| Ok(()))
        .map_err(|fault| format!("the Job could not be made: {}", fault.why()))
}

impl JobHome {
    pub(super) fn target(
        run: &Unit,
        index: usize,
        part: Option<usize>,
        grace: Duration,
    ) -> Option<Self> {
        let level = match part {
            Some(part) => Level::Part {
                target: index,
                part,
            },
            None => Level::Target(index),
        };
        Some(Self {
            unit: nested(run, level, Instant::now() + MAKE).map(Arc::new),
            outer: None,
            grace,
        })
    }

    /// A Job of its own for captures, which no run unit holds and nothing records; its handle,
    /// dropped with the home, ends whatever it still holds.
    pub(super) fn capture(grace: Duration) -> Result<Self, String> {
        Ok(Self {
            unit: Ok(Arc::new(job(
                None,
                format!("capture{}", std::process::id()),
                Level::Lease,
                Instant::now() + MAKE,
            )?)),
            outer: None,
            grace,
        })
    }

    /// A Job of its own for a launcher that no run unit holds. A Job that could not be made is
    /// kept as its cause, so every start here refuses with it.
    pub(super) fn own(grace: Duration) -> Self {
        static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            unit: job(
                None,
                format!("launcher{}-{n}", std::process::id()),
                Level::Lease,
                Instant::now() + MAKE,
            )
            .map(Arc::new),
            outer: None,
            grace,
        }
    }

    fn unit(&self) -> Result<&Arc<Unit>, String> {
        self.unit.as_ref().map_err(Clone::clone)
    }

    pub(super) fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        let target = self.unit()?;
        Ok(Self {
            unit: Ok(Arc::new(nested(target, Level::Case(index), deadline)?)),
            outer: Some(Arc::clone(target)),
            grace: self.grace,
        })
    }

    pub(super) fn placement(&self) -> Placement {
        Placement::Suspended
    }

    pub(super) fn start(
        &self,
        spec: &Spec<'_>,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let unit = self.unit().map_err(|why| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, why).boxed()
        })?;
        start::start(unit, self.outer.as_deref(), spec, gate)
    }

    pub(super) fn kill(&self) -> Result<(), String> {
        self.unit()?.stop(StopStep::Hard).map(drop)
    }

    /// Releases the leaders, then waits for the kernel to count no process in the Job. Each home
    /// has its own Job, so a case's siblings are never in this count and `sharing` changes
    /// nothing. A tree that cannot be shown gone blocks later starts.
    pub(super) fn retire(&self, exited: Vec<Exited>, _sharing: Sharing) -> Retired {
        let mut faults: Vec<String> = exited
            .into_iter()
            .filter_map(|leader| crate::producer::reap(leader).err())
            .collect();
        let mut retired = match self.unit() {
            Ok(unit) => census::retire(
                &mut || {
                    unit.active()
                        .map_err(|e| format!("the Job's processes could not be counted: {e}"))
                },
                &mut || self.kill(),
                self.grace,
                census::AFTER_KILL,
            ),
            // No Job was made, so nothing ever started here.
            Err(_) => Retired {
                retire: Retire::Clean,
                fault: None,
            },
        };
        if !faults.is_empty() {
            retired.retire = Retire::Unknown;
        }
        faults.extend(retired.fault.take());
        if retired.retire == Retire::Unknown {
            owned::block_launches();
        }
        Retired {
            retire: retired.retire,
            fault: (!faults.is_empty()).then(|| faults.join("; ")),
        }
    }

    pub(super) fn sample(&self) -> Sample {
        Sample {
            peak_bytes: self
                .unit()
                .ok()
                .and_then(|unit| unit.usage().ok())
                .map(|(_, peak)| peak),
            writes: None,
        }
    }

    pub(super) fn cpu(&self) -> Cpu {
        match self.unit().map(|unit| unit.usage()) {
            Ok(Ok((cpu, _))) => Cpu::Usec(u64::try_from(cpu.as_micros()).unwrap_or(u64::MAX)),
            _ => Cpu::Unknown,
        }
    }

    /// A case runs in a Job nested in this home's, which the case runner makes itself, so no
    /// allocation of the lease's is needed.
    pub(super) fn authorize_cases(&self, _lease: Option<&Unit>) -> Result<(), String> {
        self.unit().map(drop)
    }
}
