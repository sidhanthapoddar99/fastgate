//! A fake backend's producer home, for tests: a target's, part's or case's fake unit, which starts
//! real producers on Linux in the order the imitated platform places them, kills and retires them
//! through the unit, and reports what that platform measures. The faults the fake shows reach the
//! producers: a cap kill or a policer at the release, a census that cannot be read at retirement,
//! and a grandchild that leaves its session.

use super::super::{Cpu, Exited, Gate, Placement, Producer, Retired, Sample, Sharing, Spec};
use super::HomeOs;
use super::linux::LinuxHome;
use super::{ComposeFault, Composed, Settled};
use crate::capabilities::Measure;
use crate::isolation::fake::log::{self, Call};
use crate::isolation::fake::unit::ESCAPE_ONE;
use crate::isolation::fake::{Driver, Fault, Profile, state};
use crate::isolation::handle::{Census, Retirement};
use crate::isolation::spec::{Level, UnitName, UnitSpec};
use crate::isolation::stop::{StopReason, StopStep};
use crate::isolation::{Backend, Unit};
use crate::process::owned::{self, WorkPhase};
use crate::process::{Retire, writes::Window};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The peak a fake reports where its profile measures one. The fake measures nothing, so the
/// value only shows that a peak is reported.
pub const FAKE_PEAK: u64 = 1 << 20;
/// The CPU time a fake reports where its profile counts one.
pub const FAKE_CPU_USEC: u64 = 1_000;

#[cfg(test)]
mod tests;

pub(crate) struct FakeHome {
    /// The unit, behind a lock because its owner's evidence check may not be shared between
    /// threads; a start, a kill and a retirement each hold it for the whole call.
    unit: Mutex<Unit>,
    /// The fake unit's number, which its calls are logged under.
    id: u64,
    driver: Driver,
    /// Composes the startup shell and reaps the leaders, as with the guard off.
    linux: LinuxHome,
    grace: Duration,
    /// How many producers started here, which names each one's private marker.
    starts: AtomicU32,
}

impl From<FakeHome> for HomeOs {
    fn from(home: FakeHome) -> Self {
        HomeOs::Fake(Box::new(home))
    }
}

/// The spec of a unit at `level` inside a fake run unit; it asks nothing of its own.
fn nested_spec(level: Level, deadline: Instant) -> UnitSpec {
    UnitSpec {
        name: UnitName {
            registration: format!("fake-home-{}", std::process::id()),
            level,
        },
        memory: None,
        memory_soft: None,
        swap_off: false,
        cpu: None,
        io_accounting: false,
        deadline,
    }
}

/// How a producer of `profile` is shown placed before its workload runs: the startup shell's
/// gate on Linux, a suspended start resumed after the handoff on Windows, and on macOS a spawn
/// that places it at once, so the handoff comes first.
pub fn placement_of(profile: Profile) -> Placement {
    match profile {
        Profile::LinuxSystemd | Profile::LinuxGroup => Placement::Marker,
        Profile::Windows => Placement::Suspended,
        Profile::Macos => Placement::Atomic,
    }
}

impl FakeHome {
    fn new(unit: Unit, grace: Duration) -> Self {
        let fake = unit.fake().expect("a fake home holds a fake unit");
        let (id, driver) = (fake.id(), fake.driver().clone());
        Self {
            unit: Mutex::new(unit),
            id,
            driver,
            linux: LinuxHome::new(None, grace),
            grace,
            starts: AtomicU32::new(0),
        }
    }

    /// The number the fake unit's calls are logged under.
    #[cfg(test)]
    pub(super) fn unit_id(&self) -> u64 {
        self.id
    }

    fn unit(&self) -> MutexGuard<'_, Unit> {
        self.unit.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn nest(&self, parent: &Unit, level: Level, deadline: Instant) -> Result<Self, String> {
        let driver = parent
            .fake()
            .ok_or("a fake home nests only in a fake unit")?
            .driver();
        Backend::Fake(driver.clone())
            .create(Some(parent), &nested_spec(level, deadline), &|_| Ok(()))
            .map(|unit| Self::new(unit, self.grace))
            .map_err(|fault| fault.why().to_owned())
    }

    pub(super) fn linux(&self) -> &LinuxHome {
        &self.linux
    }

    pub(super) fn target(
        run: &Unit,
        index: usize,
        part: Option<usize>,
        grace: Duration,
    ) -> Option<Self> {
        let driver = run.fake()?.driver().clone();
        let level = match part {
            Some(part) => Level::Part {
                target: index,
                part,
            },
            None => Level::Target(index),
        };
        let deadline = Instant::now() + grace.max(Duration::from_secs(5));
        // A nested unit that cannot be made gives no home; the run unit's own making already
        // shows each fault that refuses one, so this is a broken fixture, not a fault under test.
        let unit = Backend::Fake(driver)
            .create(Some(run), &nested_spec(level, deadline), &|_| Ok(()))
            .ok()?;
        Some(Self::new(unit, grace))
    }

    pub(super) fn case(&self, index: usize, deadline: Instant) -> Result<Self, String> {
        self.nest(&self.unit(), Level::Case(index), deadline)
    }

    pub(super) fn kind(&self) -> crate::capabilities::Kind {
        self.driver.profile().kind()
    }

    pub(super) fn placement(&self) -> Placement {
        placement_of(self.driver.profile())
    }

    /// The startup shell's words, with the escape fault's wrapper before the workload when the
    /// fake shows it. A producer the imitated platform does not mark leaves its marker in the
    /// unit's own folder, which goes with the unit.
    pub(super) fn compose(&self, spec: &Spec<'_>) -> Result<Composed, ComposeFault> {
        let mut argv: Vec<String> = Vec::new();
        if self.driver.shows(Fault::EscapeOne) {
            argv.extend(ESCAPE_ONE.iter().map(|word| (*word).to_owned()));
        }
        argv.extend(spec.argv.iter().cloned());
        let marker = match self.placement() {
            Placement::Marker => spec.marker.clone(),
            Placement::Suspended | Placement::Atomic => state::dir(self.id)
                .map_err(|e| ComposeFault::Prefix(format!("fake: the unit's folder: {e}")))?
                .join(format!(
                    "marker{}",
                    self.starts.fetch_add(1, Ordering::Relaxed)
                )),
        };
        self.linux.compose(&Spec {
            argv: &argv,
            env: spec.env.clone(),
            unexported: spec.unexported,
            removed: spec.removed,
            isolated: spec.isolated,
            cwd: spec.cwd,
            marker,
        })
    }

    pub(super) fn start(
        &self,
        spec: &Spec<'_>,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let composed = self.compose(spec).map_err(|fault| {
            let why = match fault {
                ComposeFault::InvalidIsolatedName => {
                    super::super::texts::BAD_ISOLATED_NAME.to_owned()
                }
                ComposeFault::Prefix(why) => why,
            };
            Diagnostic::error(&code::CANNOT_START, why).boxed()
        })?;
        self.start_composed(&composed, spec.cwd, gate)
    }

    /// Starts a producer in the order its profile places one. Where creation places it at once,
    /// the handoff is asked first, and a refused handoff starts nothing. Elsewhere the producer
    /// is made and placed behind its gate, and the handoff opens the gate.
    pub(super) fn start_composed(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Producer> {
        let unit = self.unit();
        let fake = unit.fake().expect("a fake home holds a fake unit");
        let words = &composed.words;
        let mut cmd = Command::new(&words[0]);
        let (tag, value) = fake.tag();
        cmd.args(&words[1..])
            .current_dir(cwd)
            .envs(composed.environment.iter().map(|(k, v)| (k, v)))
            .env(tag, value)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let Gate {
            deadline,
            check,
            placed,
        } = gate;
        let deadline = *deadline;
        if let Some(check) = check {
            check(WorkPhase::Preflight, deadline, &mut || Ok(()))?;
        }
        let fault = |e: &std::io::Error| {
            Diagnostic::error(
                &code::CANNOT_START,
                super::super::texts::not_started(&words[0], e),
            )
            .boxed()
        };
        let authorize = |open: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            log::push(Call::Authorize(fake.id()));
            open()
        };
        let atomic = self.placement() == Placement::Atomic;
        if atomic {
            let mut authorized = false;
            let mut grant = || {
                authorized = true;
                Ok(())
            };
            match check {
                Some(check) => {
                    check(WorkPhase::Handoff, deadline, &mut || authorize(&mut grant))?;
                }
                None => authorize(&mut grant)?,
            }
            if !authorized {
                return Err(Diagnostic::error(
                    &code::CANNOT_START,
                    "the handoff did not authorize the producer",
                )
                .boxed());
            }
        }
        let child = owned::launch(
            &mut cmd,
            deadline,
            |pid| {
                fake.placed(pid)
                    .and_then(|()| placed(pid))
                    .map_err(|e| fault(&e))
            },
            |open| {
                let opened = if atomic {
                    open()
                } else {
                    match check {
                        Some(check) => {
                            check(WorkPhase::Handoff, deadline, &mut || authorize(&mut *open))
                        }
                        None => authorize(open),
                    }
                };
                opened.map(|()| fake.released())
            },
            fault,
        )?;
        Ok(Producer::from_child(child))
    }

    pub(super) fn kill(&self) -> Result<(), String> {
        log::push(Call::Kill(self.id));
        self.unit().stop(StopStep::Hard).map(|_| ())
    }

    pub(super) fn retire(&self, exited: Vec<Exited>, sharing: Sharing) -> Retired {
        let window = Window::open();
        let settled = self.settle(exited, sharing, &window);
        drop(window);
        if settled.retire == Retire::Unknown {
            owned::block_launches();
        }
        Retired {
            retire: settled.retire,
            fault: (!settled.faults.is_empty()).then(|| settled.faults.join("; ")),
        }
    }

    /// Reaps the leaders, then proves the unit empty through its census: empty at once is clean,
    /// emptied by a stop is killed, and a census that cannot be read is unknown at once, because
    /// no stop can be shown to have worked. A process seen leaving its session is a fault.
    pub(super) fn settle(
        &self,
        exited: Vec<Exited>,
        _sharing: Sharing,
        _window: &Window,
    ) -> Settled {
        let mut faults = Vec::new();
        let mut reaped = true;
        for leader in exited {
            if let Err(why) = crate::producer::reap(leader) {
                reaped = false;
                faults.push(why);
            }
        }
        let unit = self.unit();
        let fake = unit.fake().expect("a fake home holds a fake unit");
        let retire = match unit.census() {
            Census::Unreadable(why) => {
                fake.note_retire();
                faults.push(why);
                Retire::Unknown
            }
            census => {
                let populated = !matches!(census, Census::Empty(_));
                match unit.retire(StopReason::Leftovers, self.grace) {
                    Retirement::Proved(_) if populated => Retire::Killed,
                    Retirement::Proved(_) => Retire::Clean,
                    Retirement::Unknown(why) => {
                        faults.push(why);
                        Retire::Unknown
                    }
                }
            }
        };
        let escaped = unit.seen(self.driver.declared().retirement).escaped;
        if escaped > 0 {
            faults.push(format!(
                "{escaped} of the producer's processes left its session, so only the unit's own tracking found them"
            ));
        }
        Settled {
            retire: if reaped { retire } else { Retire::Unknown },
            faults,
            reaped,
        }
    }

    pub(super) fn sample(&self) -> Sample {
        let declared = self.driver.declared();
        let writes = match declared.writes {
            crate::capabilities::Probed::Known(Measure::Exact | Measure::LowerBound) => {
                state::dir(self.id).ok()
            }
            _ => None,
        };
        Sample {
            peak_bytes: (declared.peak.0 != Measure::Absent).then_some(FAKE_PEAK),
            writes,
        }
    }

    pub(super) fn cpu(&self) -> Cpu {
        match self.driver.declared().cpu_time {
            Measure::Exact | Measure::LowerBound => Cpu::Usec(FAKE_CPU_USEC),
            Measure::Absent => Cpu::Unknown,
        }
    }

    /// Cases may start where the imitated backend's stop reaches each case's tree.
    pub(super) fn authorize_cases(&self, _lease: Option<&Unit>) -> Result<(), String> {
        Ok(())
    }
}
