//! The live memory and PSI readings the queue uses for admission and to choose memory retirements.

use crate::machine::{self, parse};
use fast_gate_diag::{Diagnostic, Result as GateResult, codes::queue as code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a granted command may wait for a safe memory reading before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartWait {
    No,
    For(Duration),
    Unlimited,
}

impl StartWait {
    pub(crate) fn until(deadline: Option<Instant>) -> Self {
        match deadline {
            Some(at) => Self::For(at.saturating_duration_since(Instant::now())),
            None => Self::Unlimited,
        }
    }

    /// Checks under the caller's admission transaction. That transaction must be released
    /// before returning a memory wait, so cancellations and other runs can use it.
    pub(crate) fn check<T>(
        self,
        mut check: impl FnMut() -> GateResult<T>,
        notify: impl FnOnce() -> GateResult<()>,
    ) -> GateResult<T> {
        let began = Instant::now();
        let mut fault = match check() {
            Err(d) if d.code.id == code::WOULD_WAIT.id => d,
            done => return done,
        };
        let deadline = match self {
            Self::No => return Err(fault),
            Self::Unlimited => None,
            Self::For(cap) => Some(began.checked_add(cap).ok_or_else(|| {
                Diagnostic::error(&code::COMMAND_NOT_RUN, "the memory wait limit is too large")
            })?),
        };
        notify()?;
        loop {
            let left = deadline.map(|at| at.saturating_duration_since(Instant::now()));
            std::thread::sleep(left.map_or(crate::Wait::POLL, |d| d.min(crate::Wait::POLL)));
            if deadline.is_some_and(|at| Instant::now() >= at) {
                return Err(memory_deadline(&fault));
            }
            match check() {
                Err(d) if d.code.id == code::WOULD_WAIT.id => fault = d,
                Ok(_) if deadline.is_some_and(|at| Instant::now() >= at) => {
                    return Err(memory_deadline(&fault));
                }
                done => return done,
            }
        }
    }
}

fn memory_deadline(fault: &Diagnostic) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!(
            "the start deadline expired while waiting for memory: {}",
            fault.cause
        ),
    ))
}

/// The memory gate for new work that already has its share.
pub(crate) fn start_block(available: u64, reserve: u64, pressure: Option<f64>) -> Option<String> {
    if available < reserve {
        return Some(format!(
            "available memory is {}, below the reserve of {}",
            crate::bytes(available),
            crate::bytes(reserve)
        ));
    }
    pressure
        .filter(|p| *p >= crate::schedule::PRESSURE_STOP)
        .map(|p| format!("memory PSI full avg10 is {p:.2}%"))
}

/// What a run's starter watches while the run's command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// The available memory below which the run is retired, in bytes.
    pub floor: u64,
    /// Where available memory is read: `/proc/meminfo`, or a file of its format a test writes.
    pub meminfo: PathBuf,
}

pub(crate) struct Reading {
    pub(crate) available: u64,
    pub(crate) full10: Option<f64>,
}

impl Reading {
    pub(crate) fn breach(&self, floor: u64) -> Option<String> {
        (self.available < floor).then(|| {
            let pressure = self
                .full10
                .map_or_else(String::new, |p| format!(" (memory PSI full avg10 {p:.2}%)"));
            format!(
                "available memory fell to {}, below the floor of {}{pressure}",
                crate::bytes(self.available),
                crate::bytes(floor)
            )
        })
    }
}

impl Watch {
    pub(crate) fn for_lease(lease: &crate::model::Lease) -> Self {
        Self {
            floor: lease.kept.map_or(0, |kept| kept.floor),
            meminfo: machine::MEMINFO.into(),
        }
    }

    pub(crate) fn available(&self) -> Result<u64, String> {
        let file = self.meminfo.display();
        let text = crate::bounded_io::text(&self.meminfo)
            .map_err(|e| format!("available memory could not be read from {file}: {e}"))?;
        parse::meminfo(&text, "MemAvailable").ok_or_else(|| {
            format!("available memory could not be read: {file} has no `MemAvailable`")
        })
    }

    // Reuse the private CLI queue's probe inside the launcher and runner processes. Explicit
    // meminfo fixtures still supply their own readings for floor and recovery tests.
    pub(crate) fn fixed_reading(&self) -> Option<Reading> {
        if self.meminfo == std::path::Path::new(machine::MEMINFO)
            && let crate::Probe::Fixed(machine) = crate::Probe::configured()
        {
            return Some(Reading {
                available: machine.memory_available,
                full10: machine.memory_full10,
            });
        }
        None
    }

    pub(crate) fn sample(&self) -> Result<Reading, String> {
        if let Some(reading) = self.fixed_reading() {
            return Ok(reading);
        }
        let available = self.available()?;
        let full10 = machine::memory_pressure().map_err(|d| d.cause)?;
        Ok(Reading { available, full10 })
    }

    #[cfg(test)]
    pub(crate) fn breached(&self) -> Option<String> {
        match self.sample() {
            Ok(reading) => reading.breach(self.floor),
            Err(why) => Some(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pressure_spike_waits_until_a_new_sample_clears_it() {
        let pressure = std::cell::Cell::new(Some(12.95));
        let ready = || match start_block(20 << 30, 10 << 30, pressure.get()) {
            Some(why) => Err(Box::new(Diagnostic::error(&code::WOULD_WAIT, why))),
            None => Ok("the payload may start"),
        };
        let started = StartWait::For(Duration::from_secs(5))
            .check(ready, || {
                assert!(ready().expect_err("blocked").cause.contains("12.95%"));
                pressure.set(Some(0.0));
                Ok(())
            })
            .expect("pressure recovered");
        assert_eq!(started, "the payload may start");
    }

    #[test]
    fn a_memory_wait_at_its_deadline_returns_exit_three_with_the_reason() {
        let fault = StartWait::For(Duration::ZERO)
            .check(
                || {
                    Err::<(), _>(Box::new(Diagnostic::error(
                        &code::WOULD_WAIT,
                        "still blocked",
                    )))
                },
                || Ok(()),
            )
            .expect_err("expired");
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("deadline expired") && fault.cause.contains("still blocked"));
    }

    #[test]
    fn the_floor_is_breached_below_it_and_when_unreadable() {
        let dir = tempfile::tempdir().expect("temp");
        let meminfo = dir.path().join("meminfo");
        let watch = Watch {
            floor: 2 << 30,
            meminfo: meminfo.clone(),
        };
        assert!(
            watch
                .breached()
                .expect("no file")
                .contains("could not be read")
        );
        std::fs::write(&meminfo, "MemTotal: 8388608 kB\n").expect("write");
        assert!(watch.breached().expect("no field").contains("MemAvailable"));
        std::fs::write(&meminfo, "MemAvailable: 4194304 kB\n").expect("write");
        assert_eq!(watch.breached(), None, "4 GiB is above the floor");
        std::fs::write(&meminfo, "MemAvailable: 1048576 kB\n").expect("write");
        assert!(watch.breached().expect("below").contains("below the floor"));
    }
}
