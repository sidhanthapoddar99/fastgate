//! A target's producers in a Job of its own. The coordinator holds the Job's only handle, which
//! ends every process in it when closed, and the kernel nests the Job in the run's Job at its
//! first process. A case's Job nests in its target's. Each producer is created suspended inside
//! the Job, so it is placed before its first instruction; its tree is shown retired when the
//! kernel counts no process in the Job.

mod start;

use super::super::{Cpu, Exited, Gate, Placement, Producer, Retired, Sample, Sharing};
use super::{Composed, HomeOs};
use crate::isolation::job::Driver;
use crate::isolation::job::producer::{census, telemetry::Watch};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::StopStep;
use crate::isolation::{Backend, Unit};
use crate::process::{Retire, owned};
use fastgate_base::sync::lock;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// How long making a target's Job may take.
const MAKE: Duration = Duration::from_secs(10);

/// How often a stop reads whether each Job it ended is empty.
const EMPTY_POLL: Duration = Duration::from_millis(10);

/// Every Job a home of this process made, held weakly, so a stop with no home in hand still
/// reaches each one, and a home that was dropped frees its Job.
static LIVE: Mutex<Vec<Weak<Unit>>> = Mutex::new(Vec::new());

fn live() -> MutexGuard<'static, Vec<Weak<Unit>>> {
    lock(&LIVE)
}

/// Keeps `unit` where a stop finds it.
fn held(unit: Unit) -> Arc<Unit> {
    let unit = Arc::new(unit);
    let mut live = live();
    live.retain(|held| held.strong_count() > 0);
    live.push(Arc::downgrade(&unit));
    unit
}

/// Ends every Job the homes of this process hold, then waits up to `wait` for the kernel to count
/// no process in each. A Job that could not be ended, counted, or shown empty in time is an error,
/// so a stop never claims a tree gone that it did not see gone.
pub(crate) fn end_all(wait: Duration) -> Result<(), String> {
    let units: Vec<Arc<Unit>> = live().iter().filter_map(Weak::upgrade).collect();
    end_each(units, wait)
}

/// Ends each of `units`, then waits up to `wait` for the kernel to count no process in each.
pub(crate) fn end_each(units: Vec<Arc<Unit>>, wait: Duration) -> Result<(), String> {
    let mut faults: Vec<String> = units
        .iter()
        .filter_map(|unit| unit.stop(StopStep::Hard).err())
        .collect();
    let end = Instant::now() + wait;
    let mut left = units;
    loop {
        let mut still = Vec::new();
        for unit in left {
            match unit.active() {
                Ok(0) => {}
                Ok(_) => still.push(unit),
                Err(e) => faults.push(format!("a Job's processes could not be counted: {e}")),
            }
        }
        if still.is_empty() || Instant::now() >= end {
            if !still.is_empty() {
                faults.push(format!(
                    "{} Job(s) still held a process {wait:?} after they were ended",
                    still.len()
                ));
            }
            break;
        }
        left = still;
        std::thread::sleep(EMPTY_POLL);
    }
    match faults.is_empty() {
        true => Ok(()),
        false => Err(faults.join("; ")),
    }
}

pub(crate) struct JobHome {
    /// The home's Job, or why it could not be made, so every start here refuses with the cause.
    unit: Result<Arc<Unit>, String>,
    /// A case home's target, whose Job the case's nests in.
    outer: Option<Arc<Unit>>,
    /// Builds can run in a standalone launcher or a target. Cases stay strict.
    pub(super) watch: Option<Arc<Watch>>,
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
    let spec = UnitSpec::nested(registration, level, deadline);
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
            unit: nested(run, level, Instant::now() + MAKE).map(held),
            watch: None,
            outer: None,
            grace,
        })
    }

    /// A Job of its own for a launcher or a capture, which no run unit holds and nothing records;
    /// its handle, dropped with the home, ends whatever it still holds. A Job that could not be
    /// made is kept as its cause, so every start here refuses with it.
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
            .map(held),
            watch: None,
            outer: None,
            grace,
        }
    }

    pub(super) fn watch_linkers(&mut self) {
        if let Ok(unit) = &self.unit {
            self.watch = Some(Watch::new(unit.producer_job()));
        }
    }

    /// The home's Job, and whether a stop of the whole process would find it.
    #[cfg(test)]
    pub(super) fn held_job(&self) -> Option<(Arc<Unit>, bool)> {
        let unit = self.unit.as_ref().ok()?;
        let found = live()
            .iter()
            .any(|held| held.upgrade().is_some_and(|held| Arc::ptr_eq(&held, unit)));
        Some((Arc::clone(unit), found))
    }

    #[cfg(test)]
    pub(super) fn unmade(why: &str) -> Self {
        Self {
            unit: Err(why.to_owned()),
            watch: None,
            outer: None,
            grace: Duration::ZERO,
        }
    }

    fn unit(&self) -> Result<&Arc<Unit>, String> {
        self.unit.as_ref().map_err(Clone::clone)
    }

    pub(super) fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        let target = self.unit()?;
        Ok(Self {
            unit: Ok(held(nested(target, Level::Case(index), deadline)?)),
            outer: Some(Arc::clone(target)),
            watch: None,
            grace: self.grace,
        })
    }

    pub(super) fn placement(&self) -> Placement {
        Placement::Suspended
    }

    pub(super) fn start(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let unit = self.unit().map_err(|why| {
            fastgate_diag::Diagnostic::error(&fastgate_diag::codes::run::CANNOT_START, why).boxed()
        })?;
        start::start(
            unit,
            self.outer.as_deref(),
            composed,
            cwd,
            gate,
            self.watch.clone(),
        )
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
        let mut check = self
            .watch
            .as_ref()
            .filter(|_| faults.is_empty())
            .map(|watch| watch.retirement());
        let mut leftover = None;
        let mut retired = match self.unit() {
            Ok(unit) => census::retire(
                &mut || {
                    unit.active()
                        .map_err(|e| format!("the Job's processes could not be counted: {e}"))
                },
                &mut || {
                    leftover = Watch::leftovers(unit.producer_job());
                    self.kill()
                },
                self.grace,
                census::AFTER_KILL,
                &mut || check.as_mut().and_then(|lone| lone()),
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
        faults.extend(leftover);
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
}
