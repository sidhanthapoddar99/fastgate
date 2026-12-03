//! The live memory and PSI readings the queue uses for admission and to choose memory retirements.

use crate::machine::{self, parse};
use fastgate_diag::{Diagnostic, Result as GateResult, codes::queue as code};
use fastgate_process::deadline::MonotonicDeadline;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a granted command may wait for a safe memory reading before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartWait {
    No,
    For(Duration),
    /// The shared absolute cutoff of a launch with an existing budget.
    Until(MonotonicDeadline),
    /// An owned live command must both start and exit before this absolute cutoff.
    LiveUntil(MonotonicDeadline),
    Unlimited,
}

/// A timeout stamped by the starter, carried unchanged across exec on the monotonic clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartWindow {
    No,
    Until(MonotonicDeadline),
    LiveUntil(MonotonicDeadline),
    LaneUntil(MonotonicDeadline),
    Unlimited,
}

pub(super) const OPENING_TIMEOUT: Duration = Duration::from_secs(20);

fn opening_timeout() -> Duration {
    #[cfg(feature = "test-queue")]
    if std::env::var_os("FASTGATE_PRIVATE_QUEUE").is_some_and(|value| value == "1")
        && std::env::var_os("FG_TEST_SHORT_OPENING").is_some_and(|value| value == "1")
    {
        return Duration::from_secs(3);
    }
    OPENING_TIMEOUT
}

/// The starter and launcher share one opening watchdog. A memory wait can begin only after
/// the launcher has prepared its scope and acknowledged that it is waiting for memory.
#[derive(Debug, Clone, Copy)]
pub(super) struct StartTimers {
    pub(super) opening: MonotonicDeadline,
    pub(super) memory: StartWindow,
}

impl StartTimers {
    pub(super) fn begin(memory: StartWindow) -> Self {
        let opening = memory.lane_cutoff().unwrap_or_else(|| {
            let limit = MonotonicDeadline::after(opening_timeout()).expect("opening watchdog");
            memory.cutoff().map_or(limit, |end| limit.min(end))
        });
        Self { opening, memory }
    }

    pub(super) fn opening_deadline(self) -> GateResult<Instant> {
        self.opening.instant().ok_or_else(clock_limit)
    }
}

#[cfg(test)]
#[test]
fn the_opening_watchdog_default_is_twenty_seconds() {
    assert_eq!(opening_timeout(), Duration::from_secs(20));
}

impl StartWait {
    /// Start one absolute budget before admission, rather than restarting it at launch.
    pub fn deadline_after(cap: Duration) -> fastgate_diag::Result<Instant> {
        Instant::now().checked_add(cap).ok_or_else(clock_limit)
    }

    pub(super) fn begin(self) -> GateResult<StartWindow> {
        let window = match self {
            Self::No => StartWindow::No,
            Self::For(cap) => {
                StartWindow::Until(MonotonicDeadline::after(cap).ok_or_else(clock_limit)?)
            }
            Self::Until(cutoff) => StartWindow::Until(cutoff),
            Self::LiveUntil(cutoff) => StartWindow::LiveUntil(cutoff),
            Self::Unlimited => StartWindow::Unlimited,
        };
        window.deadline()?;
        Ok(window)
    }
}

impl StartWindow {
    pub(super) fn for_lane(self) -> GateResult<Self> {
        match self {
            Self::Until(at) => Ok(Self::LaneUntil(at)),
            _ => Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "lane startup requires a finite deadline",
            ))),
        }
    }

    pub(super) fn cutoff(self) -> Option<MonotonicDeadline> {
        match self {
            Self::Until(cutoff) | Self::LiveUntil(cutoff) | Self::LaneUntil(cutoff) => Some(cutoff),
            Self::No | Self::Unlimited => None,
        }
    }

    pub(super) fn lane_cutoff(self) -> Option<MonotonicDeadline> {
        match self {
            Self::LaneUntil(cutoff) => Some(cutoff),
            _ => None,
        }
    }

    pub(super) fn live_cutoff(self) -> Option<MonotonicDeadline> {
        match self {
            Self::LiveUntil(cutoff) => Some(cutoff),
            _ => None,
        }
    }

    pub(super) fn check_lane_cutoff(self) -> GateResult<()> {
        if self.lane_cutoff().is_some_and(MonotonicDeadline::expired) {
            return Err(Box::new(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "the shared lane startup deadline elapsed",
            )));
        }
        Ok(())
    }

    pub(super) fn deadline(self) -> GateResult<Option<Instant>> {
        match self {
            Self::Until(cutoff) | Self::LiveUntil(cutoff) | Self::LaneUntil(cutoff) => {
                cutoff.instant().map(Some).ok_or_else(clock_limit)
            }
            Self::No | Self::Unlimited => Ok(None),
        }
    }
}

pub(super) fn clock_limit() -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        "the start time limit is too large for the monotonic clock",
    ))
}

/// Poll without holding admission between attempts. Each attempt checks the remaining time
/// before obtaining permission and must check again immediately before authorizing its payload.
pub(crate) fn check_start<T>(
    deadline: Option<Instant>,
    wait: bool,
    mut check: impl FnMut(Option<Instant>) -> GateResult<T>,
    notify: impl FnOnce() -> GateResult<()>,
) -> GateResult<T> {
    let mut why = None;
    let mut notify = Some(notify);
    loop {
        check_time(deadline, why.as_deref())?;
        let result = crate::bounded_io::within(deadline, || check(deadline));
        if let Err(d) = &result
            && d.code.id == code::WOULD_WAIT.id
        {
            if !wait {
                return result;
            }
            why = Some(d.cause.clone());
        }
        check_time(deadline, why.as_deref())?;
        if !matches!(&result, Err(d) if d.code.id == code::WOULD_WAIT.id) {
            return result;
        }
        if let Some(notify) = notify.take() {
            notify()?;
        }
        let poll = deadline.map_or(crate::Wait::POLL, |end| {
            end.saturating_duration_since(Instant::now())
                .min(crate::Wait::POLL)
        });
        std::thread::sleep(poll);
    }
}

pub(crate) fn check_time(deadline: Option<Instant>, why: Option<&str>) -> GateResult<()> {
    if deadline.is_none_or(|end| Instant::now() < end) {
        return Ok(());
    }
    let mut cause = "the start deadline expired while waiting for resources".to_owned();
    if let Some(why) = why {
        cause.push_str(": ");
        cause.push_str(why);
    }
    Err(Box::new(Diagnostic::error(&code::COMMAND_NOT_RUN, cause)))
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
    pub(crate) fn fixed_reading(&self) -> Option<Result<Reading, String>> {
        let private_file = self.meminfo != std::path::Path::new(machine::MEMINFO);
        match crate::Probe::configured() {
            crate::Probe::Fixed(machine) if !private_file => Some(Ok(Reading {
                available: machine.memory_available,
                full10: machine.memory_full10,
            })),
            crate::Probe::Fixed(_) => Some(self.file_fixture_reading()),
            crate::Probe::Live if cfg!(test) && private_file => Some(self.file_fixture_reading()),
            crate::Probe::Live => None,
        }
    }

    // A floor fixture drives MemAvailable through its own file. Its PSI is private too.
    fn file_fixture_reading(&self) -> Result<Reading, String> {
        Ok(Reading {
            available: self.available()?,
            full10: None,
        })
    }

    pub(crate) fn sample(&self) -> Result<Reading, String> {
        if let Some(reading) = self.fixed_reading() {
            return reading;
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
        let started = check_start(
            StartWait::For(Duration::from_secs(5))
                .begin()
                .expect("window")
                .deadline()
                .expect("deadline"),
            true,
            |_| ready(),
            || {
                assert!(ready().expect_err("blocked").cause.contains("12.95%"));
                pressure.set(Some(0.0));
                Ok(())
            },
        )
        .expect("pressure recovered");
        assert_eq!(started, "the payload may start");
    }

    #[test]
    fn a_memory_wait_at_its_deadline_returns_exit_three_with_the_reason() {
        let fault = check_start::<()>(
            StartWait::For(Duration::ZERO)
                .begin()
                .expect("window")
                .deadline()
                .expect("deadline"),
            true,
            |_| panic!("an expired first sample must not run"),
            || panic!("an expired first sample must not wait"),
        )
        .expect_err("expired");
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("start deadline expired"));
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
        let reading = watch.sample().expect("the private reading");
        assert_eq!(reading.available, 4 << 30);
        assert_eq!(reading.full10, None);
        assert_eq!(watch.breached(), None, "4 GiB is above the floor");
        std::fs::write(&meminfo, "MemAvailable: 1048576 kB\n").expect("write");
        assert!(watch.breached().expect("below").contains("below the floor"));
    }
}
