//! Waiting for a started command: its memory is sampled while it runs, and once the launcher exits
//! the slice is confirmed empty before the run is recorded as ended. The launcher keeps the floor
//! and ends the tree on a cancel, so this side only reads what it wrote.

use super::{Ack, Ended, Finished, GRACE, POLL, Start, Started, ack_name, read_ack};
use crate::bounded_io::{self, MonotonicDeadline};
use crate::history::Measured;
use crate::machine;
use crate::model::now_ms;
use crate::store::{Presence, io};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use rustix::fd::OwnedFd;
use std::path::Path;
use std::time::{Duration, Instant};

const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);

/// A memory receipt can extend startup while memory is unsafe. Once the launcher moves on, the
/// short watchdog is armed again until it reports that the payload was executed.
#[derive(Clone, Copy)]
enum Startup {
    Opening(Instant),
    Memory(Option<Instant>),
    Authorizing(Instant),
    Executed,
}

impl Startup {
    fn observe(self, start: Option<&Start>, memory: Option<Instant>, now: Instant) -> Self {
        match (self, start) {
            (Self::Executed, _) | (_, Some(Start::Started(..))) => Self::Executed,
            (_, Some(Start::WaitingForMemory)) => {
                Self::Memory(memory.and_then(|at| at.checked_add(HANDOFF_TIMEOUT)))
            }
            (Self::Opening(_) | Self::Memory(_), Some(Start::Authorizing)) => {
                Self::Authorizing(now + HANDOFF_TIMEOUT)
            }
            (current, _) => current,
        }
    }

    fn overdue(self, now: Instant) -> Option<&'static str> {
        match self {
            Self::Opening(end) if now >= end => {
                Some("its launcher did not acknowledge startup in time")
            }
            Self::Memory(Some(end)) if now >= end => {
                Some("its launcher did not finish the memory wait in time")
            }
            Self::Authorizing(end) if now >= end => {
                Some("its launcher did not finish payload authorization in time")
            }
            _ => None,
        }
    }

    fn deadline(self) -> Option<Instant> {
        match self {
            Self::Opening(end) | Self::Authorizing(end) => Some(end),
            Self::Memory(end) => end,
            Self::Executed => None,
        }
    }
}

#[derive(PartialEq, Eq)]
enum ReceiptOwner {
    Waiter,
    Job,
}

pub(super) fn remove_receipt(ack: &Path, group: bool) {
    let _ = std::fs::remove_file(ack);
    if group {
        let _ = std::fs::remove_dir_all(machine::group::witness_dir(ack));
    }
}

impl Started {
    /// The process ID of the launcher, the command's parent.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The process ID of the command, once the launcher has started it.
    pub fn command_pid(&self) -> Option<u32> {
        self.command_identity().map(|(pid, _)| pid)
    }

    /// The command's process ID and birth tick from this launch's start receipt.
    pub fn command_identity(&self) -> Option<(u32, u64)> {
        match read_ack(&self.ack, self.registration.seq) {
            Ok(Some(Ack {
                start: Start::Started(pid, birth),
                ..
            })) => Some((pid, birth)),
            _ => None,
        }
    }

    /// Waits for the run to end, sampling its memory, then confirms that its slice is empty and
    /// reads what the slice measured. A run whose end cannot be told, or whose slice still holds a
    /// process, is FG8011, exit 3: its lease stays for as long as that is so.
    pub fn wait(self) -> fast_gate_diag::Result<Finished> {
        self.wait_with(None, || false, |_| {}, ReceiptOwner::Waiter)
    }

    /// Ask the supervisor to retire on deadline and keep the registration when retirement is not
    /// established. Only a settled, clean return can supply a completion receipt.
    pub fn wait_until(self, cutoff: MonotonicDeadline) -> fast_gate_diag::Result<Finished> {
        self.wait_with(Some(cutoff), || false, |_| {}, ReceiptOwner::Waiter)
    }

    /// Waits through a caller's terminal interrupt, asking the launcher to retire its tree.
    pub fn wait_observed(
        self,
        interrupt: &super::Interrupt,
        observe: impl FnMut(&std::path::Path),
    ) -> fast_gate_diag::Result<Finished> {
        self.wait_with(
            None,
            || interrupt.requested(),
            observe,
            ReceiptOwner::Waiter,
        )
    }

    pub(super) fn wait_job(
        self,
        cutoff: Option<MonotonicDeadline>,
        interrupt: Option<&super::Interrupt>,
        observe: impl FnMut(&Path),
    ) -> fast_gate_diag::Result<Finished> {
        self.wait_with(
            cutoff,
            || interrupt.is_some_and(super::Interrupt::requested),
            observe,
            ReceiptOwner::Job,
        )
    }

    fn wait_with(
        mut self,
        cutoff: Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        observe: impl FnMut(&std::path::Path),
        receipt: ReceiptOwner,
    ) -> fast_gate_diag::Result<Finished> {
        let (status, peak, startup_end) = match self.poll(cutoff, interrupted, observe) {
            Ok(ended) => ended,
            Err(d) => {
                let _ = std::thread::Builder::new().spawn(move || self.child.wait());
                return Err(d);
            }
        };
        let ack = bounded_io::within_cutoff(cutoff, || read_ack(&self.ack, self.registration.seq))
            .map_err(|why| self.unknown(&why))?;
        let startup_deadline = match ack.as_ref().map(|ack| &ack.start) {
            Some(Start::Started(..)) => None,
            _ => Some(startup_end),
        };
        if startup_deadline.is_some_and(|end| Instant::now() >= end) {
            let wall_ms = self.began.elapsed().as_millis() as u64;
            let outcome = ended(ack.as_ref(), status, |why| self.unknown(why))?;
            // The terminal receipt proves the command did not start. Leave retirement and
            // removal of the receipt to recovery, which has its own budget.
            return Ok(self.report(ack, outcome, wall_ms, None));
        }
        let deadline = match (
            cutoff.and_then(MonotonicDeadline::instant),
            startup_deadline,
        ) {
            (Some(caller), Some(startup)) => Some(caller.min(startup)),
            (caller, startup) => caller.or(startup),
        };
        crate::bounded_io::within(deadline, || {
            self.finish(status, peak, ack, deadline, receipt)
        })
    }

    fn finish(
        self,
        status: std::process::ExitStatus,
        peak: Option<u64>,
        ack: Option<Ack>,
        deadline: Option<Instant>,
        receipt: ReceiptOwner,
    ) -> fast_gate_diag::Result<Finished> {
        let wall_ms = self.began.elapsed().as_millis() as u64;
        let (used, events, scope_oom) = self.settle(deadline)?;
        let a = self.store.admission_for_start(deadline)?;
        let record = self.store.registered_launch(&self.registration)?;
        let result = ended(ack.as_ref(), status, |why| self.unknown(why));
        let ended = judge_memory(result, &events, scope_oom)?;
        if self.owns {
            let ack = ack_name(&self.ack);
            if record.pending_creation() && matches!(ended, Ended::Cancelled(None)) {
                // A gated cancellation can retire the slice before the launcher attaches.
                self.store.finish_unstarted(&a, &self.registration, ack)?;
            } else {
                self.store.end_launch(&a, &self.registration, ack)?;
            }
        }
        drop(a);
        if receipt == ReceiptOwner::Waiter {
            remove_receipt(&self.ack, self.owns && self.slice.is_none());
        }
        let measured = used
            .filter(|_| matches!(ended, Ended::Exited(_) | Ended::Retired(_)))
            .and_then(|u| Some((u, peak_of(peak)?)))
            .map(|(u, peak)| Measured {
                at_ms: now_ms(),
                peak,
                cpu_usec: u.cpu_usec,
                wall_ms,
            });
        Ok(self.report(ack, ended, wall_ms, measured))
    }

    fn report(
        self,
        ack: Option<Ack>,
        ended: Ended,
        wall_ms: u64,
        measured: Option<Measured>,
    ) -> Finished {
        Finished {
            ended,
            wall_ms,
            measured,
            left: ack.as_ref().map_or(0, |a| a.left),
            temp: ack.and_then(|a| a.temp),
            unmeasured: match &self.slice {
                None => Some(super::FALLBACK_WARNING.to_owned()),
                Some(_) => Some("its memory was not sampled while it ran".to_owned()),
            }
            .filter(|_| measured.is_none()),
            warnings: self.warnings,
        }
    }

    /// Waits for the launcher to exit, sampling the slice's memory. A launcher that has not
    /// acknowledged its command by the startup deadline cannot keep the caller waiting.
    fn poll(
        &mut self,
        cutoff: Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        observe: impl FnMut(&Path),
    ) -> fast_gate_diag::Result<(std::process::ExitStatus, Option<u64>, Instant)> {
        let pidfd = machine::procs::pin(self.child.id()).map_err(|why| self.unknown(&why))?;
        let result = bounded_io::within_cutoff(cutoff, || {
            self.poll_launcher(&pidfd, cutoff, interrupted, observe)
        });
        result.map_err(|fault| {
            // A failed observation leaves the launch charged. Ask the exact supervisor
            // to retire first, even when the caller's last read consumed the whole budget.
            match self.signal_launcher(&pidfd) {
                Ok(()) => fault,
                Err(signal) => Box::new((*fault).note(signal.cause)),
            }
        })
    }

    fn poll_launcher(
        &mut self,
        pidfd: &OwnedFd,
        cutoff: Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        mut observe: impl FnMut(&Path),
    ) -> fast_gate_diag::Result<(std::process::ExitStatus, Option<u64>, Instant)> {
        let mut peak: Option<u64> = None;
        let opening = self.startup.opening_deadline()?;
        let mut startup = Startup::Opening(opening);
        let memory = self.startup.memory.deadline()?;
        let mut asked = false;
        loop {
            self.check_poll_cutoff(cutoff)?;
            if let Some(foreground) = &self.foreground
                && foreground
                    .answer(self.child.id())
                    .map_err(|e| self.unknown(&format!("foreground authorization failed: {e}")))?
            {
                self.foreground = None;
            }
            if !asked && interrupted() {
                if self.foreground.is_none() {
                    self.request_interrupt(pidfd)?;
                    asked = true;
                } else if super::ack::launcher_ready(&self.ack, self.registration.seq)
                    .map_err(|why| self.unknown(&why))?
                {
                    // The ready receipt proves the child has installed its signal handler.
                    // It may already hold admission while preparing its foreground request.
                    self.signal_launcher(pidfd)?;
                    asked = true;
                }
            }
            if self.foreground.is_none()
                && let Some(slice) = &self.slice
            {
                let dir = slice.dir();
                observe(&dir);
                if let Some(used) = machine::usage(&dir) {
                    peak = Some(peak.map_or(used.memory, |p| p.max(used.memory)));
                }
            }
            self.check_poll_cutoff(cutoff)?;
            let wait = cutoff.map_or(POLL, |end| end.remaining().min(POLL));
            let exited = match &self.foreground {
                Some(foreground) => foreground
                    .exited_within(pidfd, wait)
                    .map_err(|e| e.to_string()),
                None => machine::procs::exited_within(pidfd, wait),
            };
            if exited.map_err(|why| self.unknown(&why))? {
                let status = self
                    .child
                    .wait()
                    .map_err(|e| io(&self.ack, "waited for", &e))?;
                let watchdog = startup.deadline().unwrap_or(opening);
                return Ok((
                    status,
                    peak,
                    memory.map_or(watchdog, |end| end.min(watchdog)),
                ));
            }
            self.check_poll_cutoff(cutoff)?;
            if !matches!(startup, Startup::Executed) {
                let watchdog = startup.deadline().and_then(MonotonicDeadline::from_instant);
                let ack = bounded_io::within_cutoff(watchdog, || {
                    read_ack(&self.ack, self.registration.seq)
                })
                .map_err(|why| self.unknown(&why))?;
                self.check_poll_cutoff(cutoff)?;
                startup = startup.observe(ack.as_ref().map(|a| &a.start), memory, Instant::now());
                if let Some(why) = startup.overdue(Instant::now()) {
                    return Err(self.unknown(why));
                }
            }
        }
    }

    fn request_interrupt(&self, pidfd: &OwnedFd) -> fast_gate_diag::Result<()> {
        if !self.owns {
            // An inherited command has its own launcher but shares the parent's registration.
            return self.signal_launcher(pidfd);
        }
        let _admission = self.store.admission()?;
        self.store.registered_launch(&self.registration)?;
        if !self.store.cancelled(&self.registration)? {
            self.store
                .mark_cancel(&self.registration.run, Some(self.registration.seq))?;
        }
        Ok(())
    }

    fn check_poll_cutoff(&self, cutoff: Option<MonotonicDeadline>) -> fast_gate_diag::Result<()> {
        if cutoff.is_some_and(MonotonicDeadline::expired) {
            return Err(self.unknown("the protected run reached its caller's deadline"));
        }
        Ok(())
    }

    fn signal_launcher(&self, pidfd: &OwnedFd) -> fast_gate_diag::Result<()> {
        // Let an attached supervisor stop its tree. Killing it could abandon the command.
        match rustix::process::pidfd_send_signal(pidfd, rustix::process::Signal::TERM) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => Ok(()),
            Err(e) => Err(self.unknown(&format!("its launcher could not be interrupted: {e}"))),
        }
    }

    /// Confirms the run's slice empty, giving it [`GRACE`] and then systemd's stop, and reads its
    /// usage first. A slice that still holds a process, or cannot be read, is an error.
    pub(super) fn settle(
        &self,
        deadline: Option<Instant>,
    ) -> fast_gate_diag::Result<(Option<machine::Usage>, crate::scope::MemoryEvents, bool)> {
        let Some(slice) = &self.slice else {
            if self.owns {
                let a = self.store.admission_for_start(deadline)?;
                let record = self.store.registered_launch(&self.registration)?;
                let presence = record.presence();
                drop(a);
                match presence {
                    Presence::Absent => {}
                    Presence::Present | Presence::Retiring => {
                        return Err(self.unknown("its group has not retired"));
                    }
                    Presence::Unknown(why) => return Err(self.unknown(&why)),
                }
            }
            return Ok((None, Default::default(), false));
        };
        let dir = slice.dir();
        let record = self.store.registered_launch(&self.registration)?;
        let planned = &record.slice_ownership;
        let owned = slice
            .bind_ownership(planned)
            .map_err(|why| self.unknown(&why))?;
        let held = owned.pin(&dir).map_err(|why| self.unknown(&why))?;
        let grace = Instant::now() + GRACE;
        let end = deadline.map_or(grace, |end| end.min(grace));
        let mut observation_error = None;
        loop {
            match crate::store::populated_owned(&dir, &held) {
                Ok(false) => break,
                Ok(true) => {}
                Err(why) => {
                    observation_error.get_or_insert(why);
                }
            }
            if Instant::now() >= end {
                break;
            }
            std::thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
        }
        let used = machine::usage(&dir);
        let events = crate::scope::memory_events(&dir, &held);
        let scope_oom = crate::scope::scope_killed_for_launch(&slice.scope, ack_name(&self.ack));
        if !slice.stop_owned(&owned, false) {
            return Err(self.unknown("retirement was not proved for this run's owned slice"));
        }
        if let Some(why) = observation_error {
            return Err(self.unknown(&why));
        }
        match crate::store::populated_owned(&dir, &held) {
            Ok(false) => Ok((
                used,
                events.map_err(|why| self.unknown(&why))?,
                scope_oom.map_err(|why| self.unknown(&why))?,
            )),
            Ok(true) => Err(self.unknown("its slice still holds a process after it was stopped")),
            Err(why) => Err(self.unknown(&why)),
        }
    }

    /// The run's end cannot be told.
    fn unknown(&self, why: &str) -> Box<Diagnostic> {
        Box::new(Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!(
                "how run {} ended cannot be told: {why}",
                self.registration.run
            ),
        ))
    }
}

/// How the run ended, after validating the launcher's record and exit together.
fn ended(
    ack: Option<&Ack>,
    status: std::process::ExitStatus,
    unknown: impl Fn(&str) -> Box<Diagnostic>,
) -> fast_gate_diag::Result<Ended> {
    let ack = ack.ok_or_else(|| unknown("its launcher did not acknowledge the command"))?;
    if let Some(why) = &ack.trouble {
        return Err(unknown(why));
    }
    if let Some(end) = ack.end
        && status.code() != Some(super::supervise::exit_code(end))
    {
        return Err(unknown("the launcher exit contradicts its acknowledgement"));
    }
    Ok(match (&ack.start, &ack.retired, ack.end) {
        (Start::Cancelled, ..) if status.code() == Some(3) => Ended::Cancelled(None),
        (Start::Failed(why), ..) if status.code() == Some(3) => Ended::NotRun(why.clone()),
        (Start::Started(..), Some(why), Some(_)) => Ended::Retired(why.clone()),
        (Start::Started(..), None, Some(end)) if ack.interrupted => Ended::Cancelled(Some(end)),
        (Start::Started(..), None, Some(end)) => Ended::Exited(end),
        _ => {
            return Err(unknown(&format!(
                "the launcher exited ({status}) without a consistent result"
            )));
        }
    })
}

fn judge_memory(
    result: fast_gate_diag::Result<Ended>,
    events: &crate::scope::MemoryEvents,
    scope_oom: bool,
) -> fast_gate_diag::Result<Ended> {
    let why = if events.local_oom > 0 {
        format!(
            "an allocation hit the run's hard memory cap ({} OOM events, {} OOM kills). Check the configured memory share or `fast-gate queue exec --memory`",
            events.local_oom, events.kills
        )
    } else if scope_oom {
        "systemd recorded an OOM kill in the launcher scope".into()
    } else if events.kills > 0 && !matches!(result, Ok(Ended::Retired(_))) {
        format!(
            "the kernel recorded {} OOM kill(s) in the run; the run limit, an enclosing cap, or host memory may have caused it",
            events.kills
        )
    } else {
        return result;
    };
    Ok(Ended::Retired(why))
}

/// The run's peak from its samples: only ever the sampled use less the cache the kernel can drop,
/// the measure every ask is made in, never the kernel's own peak, which counts that cache. With
/// no sample above zero the run is not measured.
fn peak_of(sampled: Option<u64>) -> Option<u64> {
    sampled.filter(|p| *p > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::watch::OPENING_TIMEOUT;

    #[test]
    fn a_local_oom_without_a_kill_invalidates_both_worker_exit_codes() {
        use std::os::unix::process::ExitStatusExt;

        let dir = tempfile::tempdir().expect("fixture");
        let group = OwnedFd::from(std::fs::File::open(dir.path()).expect("pin"));
        let local = dir.path().join("memory.events.local");
        std::fs::write(
            dir.path().join("memory.events"),
            "oom_kill 0\noom_group_kill 0\n",
        )
        .expect("no hierarchical kills");
        for oom in [0, 1] {
            std::fs::write(&local, format!("max 7\noom {oom}\noom_kill 0\n"))
                .expect("counters from the attempt");
            let events =
                crate::scope::memory_events(dir.path(), &group).expect("read pinned counters");
            for code in [0, 1] {
                let worker = std::process::ExitStatus::from_raw(code << 8);
                let result =
                    judge_memory(Ok(Ended::Exited(worker)), &events, false).expect("settled");
                if oom == 0 {
                    assert_eq!(result, Ended::Exited(worker), "max alone counts reclaim");
                } else {
                    assert!(
                        matches!(result, Ended::Retired(why) if why.contains("--memory") && why.contains("0 OOM kills"))
                    );
                }
            }
        }
    }

    #[test]
    fn memory_wait_has_its_own_limit_and_rearms_the_startup_watchdog() {
        let now = Instant::now();
        let first = Startup::Opening(now + OPENING_TIMEOUT);
        let memory = now + Duration::from_secs(90);
        let cancelled = first.observe(Some(&Start::Cancelled), Some(memory), now + OPENING_TIMEOUT);
        assert!(cancelled.overdue(now + OPENING_TIMEOUT).is_some());
        let waiting = first.observe(Some(&Start::WaitingForMemory), Some(memory), now);
        assert!(waiting.overdue(now + OPENING_TIMEOUT).is_none());
        assert!(
            waiting
                .overdue(memory + HANDOFF_TIMEOUT)
                .unwrap()
                .contains("memory wait")
        );
        let authorizing = waiting.observe(Some(&Start::Authorizing), Some(memory), memory);
        assert!(
            authorizing
                .overdue(memory + HANDOFF_TIMEOUT)
                .unwrap()
                .contains("authorization")
        );
        let again = authorizing.observe(Some(&Start::WaitingForMemory), Some(memory), now);
        assert!(again.overdue(now + OPENING_TIMEOUT).is_none());
        let started = again.observe(Some(&Start::Started(7, 9)), Some(memory), memory);
        assert!(started.overdue(memory + OPENING_TIMEOUT).is_none());
    }

    #[test]
    fn acknowledgement_trouble_and_uncertain_start_outrank_a_clean_status() {
        use std::os::unix::process::ExitStatusExt;
        let zero = std::process::ExitStatus::from_raw(0);
        let mut ack = Ack {
            start: Start::Started(7, 19),
            retired: None,
            temp: None,
            interrupted: false,
            trouble: Some("tree unavailable".to_owned()),
            left: 0,
            end: Some(zero),
        };
        let unknown = |why: &str| Box::new(Diagnostic::error(&code::COMMAND_NOT_RUN, why));
        let err = ended(Some(&ack), zero, unknown).expect_err("supervision failed");
        assert!(err.cause.contains("tree unavailable"));
        ack.start = Start::Uncertain;
        ack.trouble = None;
        assert!(ended(Some(&ack), zero, unknown).is_err());
        ack.start = Start::Started(7, 19);
        assert!(
            ended(
                Some(&ack),
                std::process::ExitStatus::from_raw(3 << 8),
                unknown
            )
            .is_err()
        );
    }

    #[test]
    fn a_successful_wrapper_does_not_hide_an_oom_kill() {
        let clean = Ended::Exited(std::os::unix::process::ExitStatusExt::from_raw(0));
        let mut events = crate::scope::MemoryEvents::default();
        assert_eq!(
            judge_memory(Ok(clean.clone()), &events, false).unwrap(),
            clean
        );
        events.kills = 1;
        assert!(matches!(
            judge_memory(Ok(clean), &events, false).unwrap(),
            Ended::Retired(why) if why.contains("OOM kill")
        ));
    }

    #[test]
    fn a_run_with_no_sample_is_not_measured() {
        assert_eq!(peak_of(None), None);
        assert_eq!(peak_of(Some(0)), None);
        assert_eq!(peak_of(Some(5)), Some(5));
    }
}
