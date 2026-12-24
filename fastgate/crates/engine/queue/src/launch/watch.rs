//! The live memory and PSI readings the queue uses for admission and to choose memory retirements.

use crate::machine;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::kernel_files;
use fastgate_diag::{Diagnostic, Result as GateResult, codes::queue as code};
use fastgate_exec::process::{placing::PLACEMENT, room::Wait};
use fastgate_schedule::model::{Machine, stalls};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a granted command may wait for a safe memory reading before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartWait {
    No,
    For(Duration),
    /// The shared absolute cutoff of a launch with an existing budget.
    Until(MonotonicDeadline),
    Unlimited,
}

/// A timeout stamped by the starter, carried unchanged across exec on the monotonic clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartWindow {
    No,
    Until(MonotonicDeadline),
    Unlimited,
}

/// The opening waits for systemd above all.
pub(super) const OPENING_TIMEOUT: Duration = PLACEMENT;

pub(super) fn opening_timeout() -> Duration {
    #[cfg(feature = "test-queue")]
    if let Some(short) = std::env::var_os("FG_TEST_OPENING_SECONDS") {
        let seconds = short.to_str().and_then(|short| short.parse().ok());
        return Duration::from_secs(seconds.expect("FG_TEST_OPENING_SECONDS is a number"));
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
        let limit = MonotonicDeadline::after(opening_timeout()).expect("opening watchdog");
        let opening = memory.cutoff().map_or(limit, |end| limit.min(end));
        Self { opening, memory }
    }

    pub(super) fn opening_deadline(self) -> GateResult<Instant> {
        self.opening.instant().ok_or_else(clock_limit)
    }
}

#[cfg(test)]
#[test]
fn an_opening_waits_for_systemd_as_long_as_any_start() {
    assert_eq!(opening_timeout(), PLACEMENT);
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
            Self::Unlimited => StartWindow::Unlimited,
        };
        window.deadline()?;
        Ok(window)
    }
}

impl StartWindow {
    pub(super) fn cutoff(self) -> Option<MonotonicDeadline> {
        match self {
            Self::Until(cutoff) => Some(cutoff),
            Self::No | Self::Unlimited => None,
        }
    }

    pub(super) fn deadline(self) -> GateResult<Option<Instant>> {
        self.cutoff()
            .map(|cutoff| cutoff.instant().ok_or_else(clock_limit))
            .transpose()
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
    check: impl FnMut(Option<Instant>) -> GateResult<T>,
) -> GateResult<T> {
    let mut quiet = Wait::new(&|_| {});
    let wait = wait.then_some(&mut quiet);
    check_start_until(deadline, wait, &|| false, check)
}

/// Like [`check_start`], but refuses as cancelled before each attempt, the first included, once
/// `stop` says the start is no longer wanted, so a run that stopped never waits for resources.
/// `wait` hears what each attempt lacks; without one, the first attempt decides.
pub(crate) fn check_start_until<T>(
    deadline: Option<Instant>,
    mut wait: Option<&mut Wait<'_>>,
    stop: &dyn Fn() -> bool,
    mut check: impl FnMut(Option<Instant>) -> GateResult<T>,
) -> GateResult<T> {
    let mut why = None;
    loop {
        if stop() {
            return Err(Box::new(Diagnostic::error(
                &code::CANCELLED,
                "the run stopped while the start waited for resources",
            )));
        }
        check_time(deadline, why.as_deref())?;
        let result = fastgate_base::bounded_io::within(deadline, || check(deadline));
        if let Err(d) = &result
            && d.code.id == code::WOULD_WAIT.id
        {
            let Some(wait) = wait.as_mut() else {
                return result;
            };
            wait.lacks(crate::store::memory::lacking(&d.cause));
            why = Some(d.cause.clone());
        }
        check_time(deadline, why.as_deref())?;
        if !matches!(&result, Err(d) if d.code.id == code::WOULD_WAIT.id) {
            return result;
        }
        let poll = deadline.map_or(fastgate_schedule::Wait::POLL, |end| {
            end.saturating_duration_since(Instant::now())
                .min(fastgate_schedule::Wait::POLL)
        });
        fastgate_base::trace::record_poll_wakeup();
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
pub(crate) fn start_block(look: &Reading, floor: u64) -> Option<String> {
    let available = look.available;
    if available < floor {
        return Some(format!(
            "available memory is {}, below the memory floor of {}",
            fastgate_base::format::bytes(available),
            fastgate_base::format::bytes(floor)
        ));
    }
    stalls(look.total, available, look.full10).map(|full| {
        let free = fastgate_base::format::bytes(available);
        format!("{free} of memory is available and memory PSI full avg10 is {full:.2}%")
    })
}

/// What a run's starter watches while the run's command runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// Minimum available bytes at start. During supervision a breach only
    /// wakes the controller, which checks live shared protections itself.
    pub floor: u64,
    /// Where available memory is read: `/proc/meminfo`, or a file of its format a test writes.
    pub meminfo: PathBuf,
}

pub(crate) struct Reading {
    pub(crate) available: u64,
    /// All memory of the machine.
    pub(crate) total: u64,
    pub(crate) full10: Option<f64>,
}

impl Reading {
    pub(crate) fn of(machine: &Machine) -> Self {
        Self {
            available: machine.memory_available,
            total: machine.memory_total,
            full10: machine.memory_full10,
        }
    }

    pub(crate) fn breach(&self, floor: u64) -> Option<String> {
        (self.available < floor).then(|| {
            let pressure = self
                .full10
                .map_or_else(String::new, |p| format!(" (memory PSI full avg10 {p:.2}%)"));
            format!(
                "available memory fell to {}, below the floor of {}{pressure}",
                fastgate_base::format::bytes(self.available),
                fastgate_base::format::bytes(floor)
            )
        })
    }
}

impl Watch {
    pub(crate) fn for_lease(lease: &fastgate_schedule::model::Lease) -> Self {
        Self {
            // Captures in the same grant still owe its private start floor.
            // Other grants contribute their current published floor under the lock.
            floor: if lease.ticket.policy.shared.is_some() {
                lease.ticket.policy.kept.floor
            } else {
                lease.kept.map_or(0, |kept| kept.floor)
            },
            meminfo: machine::MEMINFO.into(),
        }
    }

    /// The memory available now and all of it. With no total to read, any part of it is a small one,
    /// so pressure alone holds a start back.
    pub(crate) fn memory(&self) -> Result<(u64, u64), String> {
        if self.meminfo == std::path::Path::new(machine::MEMINFO)
            && let Some(read) = machine::available_memory()
        {
            return read.map(|available| (available, u64::MAX));
        }
        let file = self.meminfo.display();
        let text = fastgate_base::bounded_io::text(&self.meminfo)
            .map_err(|e| format!("available memory could not be read from {file}: {e}"))?;
        let of = |field| kernel_files::meminfo(&text, field);
        let available = of("MemAvailable").ok_or_else(|| {
            format!("available memory could not be read: {file} has no `MemAvailable`")
        })?;
        Ok((available, of("MemTotal").unwrap_or(u64::MAX)))
    }

    // Reuse the private CLI queue's probe inside the launcher and runner processes. Explicit
    // meminfo fixtures still supply their own readings for floor and recovery tests.
    pub(crate) fn fixed_reading(&self) -> Option<Result<Reading, String>> {
        let private_file = self.meminfo != std::path::Path::new(machine::MEMINFO);
        match crate::Probe::configured() {
            crate::Probe::Fixed(machine) if !private_file => Some(Ok(Reading::of(&machine))),
            crate::Probe::Fixed(_) => Some(self.file_fixture_reading()),
            crate::Probe::Live if cfg!(test) && private_file => Some(self.file_fixture_reading()),
            crate::Probe::Live => None,
        }
    }

    // A floor fixture drives MemAvailable through its own file. Its PSI is private too.
    fn file_fixture_reading(&self) -> Result<Reading, String> {
        let (available, total) = self.memory()?;
        Ok(Reading {
            available,
            total,
            full10: None,
        })
    }

    pub(crate) fn sample(&self) -> Result<Reading, String> {
        if let Some(reading) = self.fixed_reading() {
            return reading;
        }
        let (available, total) = self.memory()?;
        let full10 = machine::memory_pressure().map_err(|d| d.cause)?;
        Ok(Reading {
            available,
            total,
            full10,
        })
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

    /// A start that waits for memory ends as cancelled at its next attempt once the run stops,
    /// not at its deadline.
    #[test]
    fn a_start_that_waits_for_memory_ends_once_the_run_stops() {
        let attempts = std::cell::Cell::new(0);
        let stop = || attempts.get() >= 2;
        let refused = check_start_until(
            Some(Instant::now() + Duration::from_secs(30)),
            Some(&mut Wait::new(&|_| {})),
            &stop,
            |_| -> GateResult<()> {
                attempts.set(attempts.get() + 1);
                Err(Box::new(Diagnostic::error(
                    &code::WOULD_WAIT,
                    "memory is low",
                )))
            },
        )
        .expect_err("the run stopped");
        assert_eq!(refused.code.id, code::CANCELLED.id, "{refused:?}");
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn a_start_asked_after_the_run_stopped_never_tries_for_admission() {
        let tried = std::cell::Cell::new(false);
        let refused = check_start_until(None, None, &|| true, |_| -> GateResult<()> {
            tried.set(true);
            Ok(())
        })
        .expect_err("the run stopped");
        assert_eq!(refused.code.id, code::CANCELLED.id);
        assert!(!tried.get());
    }

    #[test]
    fn a_pressure_spike_waits_until_a_new_sample_clears_it() {
        let pressure = std::cell::Cell::new(Some(12.95));
        let look = || Reading {
            full10: pressure.get(),
            ..pressed(12)
        };
        let ready = || match start_block(&look(), 10 << 30) {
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
            |_| {
                let sample = ready();
                if let Err(blocked) = &sample {
                    assert!(blocked.cause.contains("12.95%"));
                    pressure.set(Some(0.0));
                }
                sample
            },
        )
        .expect("pressure recovered");
        assert_eq!(started, "the payload may start");
        assert_eq!(pressure.get(), Some(0.0), "the first sample held it back");
    }

    /// A look at a machine with 64 GiB and the pressure that eight gates at their own limits made.
    fn pressed(available: u64) -> Reading {
        Reading {
            available: available << 30,
            total: 64 << 30,
            full10: Some(34.69),
        }
    }

    #[test]
    fn pressure_holds_a_command_back_only_while_the_machine_is_short_of_memory() {
        let block = |look: &Reading| start_block(look, 2 << 30);
        let why = block(&pressed(15)).expect("a short machine starts nothing");
        assert!(why.contains("15.0 GiB"), "{why}");
        assert!(why.contains("memory PSI full avg10 is 34.69%"), "{why}");
        assert_eq!(block(&pressed(16)), None);
        let calm = Reading {
            full10: Some(9.99),
            ..pressed(15)
        };
        assert_eq!(block(&calm), None);
    }

    /// The commands of a run and the queue read the same two numbers of one file.
    #[test]
    fn a_look_at_the_machine_reads_all_of_its_memory_too() {
        let dir = tempfile::tempdir().expect("temp");
        let meminfo = dir.path().join("meminfo");
        let watch = Watch {
            floor: 0,
            meminfo: meminfo.clone(),
        };
        let total = |text: &str| {
            std::fs::write(&meminfo, text).expect("write");
            let (available, total) = watch.memory().expect("a reading");
            stalls(total, available, Some(50.0))
        };
        let of = |available| format!("MemTotal: 8388608 kB\nMemAvailable: {available} kB\n");
        assert_eq!(total(&of(2_097_152)), None);
        assert_eq!(total(&of(2_097_151)), Some(50.0));
        let unknown = total("MemAvailable: 8388608 kB\n");
        assert_eq!(unknown, Some(50.0), "a doubt holds the start back");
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
