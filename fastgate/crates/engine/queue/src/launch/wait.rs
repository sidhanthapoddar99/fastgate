//! Waiting for a started command: its memory is sampled while it runs, and once the launcher exits
//! the slice is confirmed empty before the run is recorded as ended. The launcher keeps the floor
//! and ends the tree on a cancel, so this side only reads what it wrote.

use super::{Ack, Ended, Finished, GRACE, POLL, Start, Started, ack_name, read_ack};
use crate::history::Measured;
use crate::machine;
use crate::machine::procs::Pinned;
use crate::machine::units::Pin;
use crate::machine::units::systemd::scope::{RetirementError, RetirementStage};
use crate::scope::{FailedScope, LauncherOom, Slice, SliceMemory, SliceOwnership};
use crate::store::{Presence, io};
use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::Path;
use std::time::{Duration, Instant};

mod cutoff;
mod recorder;

const HANDOFF_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a launch's unit may take to read as gone once its launcher has exited: longer than
/// any backend's bounded retirement after its holder's death.
const SETTLE: Duration = Duration::from_secs(15);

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

#[derive(Clone, Copy)]
enum ReceiptOwner {
    Waiter(i32),
    Observed,
    Coordinator,
}

impl ReceiptOwner {
    fn success_code(self) -> i32 {
        match self {
            Self::Waiter(code) => code,
            Self::Observed | Self::Coordinator => 0,
        }
    }
}

pub(super) struct SampledSlice {
    owner: SliceOwnership,
    pin: Pin,
    peak: Option<u64>,
    recorder: recorder::Activity,
}

impl SampledSlice {
    fn sample(&mut self) {
        if let Some(used) = crate::machine::units::systemd::cgroup::usage::from_pin(&self.pin) {
            self.peak = self.peak.max(Some(used.memory));
        }
    }
}

#[derive(Debug)]
pub(super) struct RetiredSlice {
    owner: SliceOwnership,
    oom: Option<LauncherOom>,
    failed_scope: Option<FailedScope>,
    kernel_memory_peak: Option<u64>,
}

#[derive(Default)]
struct MemoryReport {
    measured: Option<Measured>,
    cap_at_peak: Option<u64>,
    hard_memory_limit: bool,
    memory_max_events: u64,
    payload_status: Option<std::process::ExitStatus>,
    kernel_memory_peak: Option<u64>,
}

pub(super) fn remove_receipt(ack: &Path, group: bool) {
    let _ = std::fs::remove_file(ack);
    if group {
        let _ = std::fs::remove_dir_all(machine::witness::witness_dir(ack));
    }
}

fn command_of(start: &Start) -> Option<(u32, u64)> {
    match start {
        Start::Started(pid, birth) => Some((*pid, *birth)),
        _ => None,
    }
}

pub(super) struct CommandObserver(
    Box<dyn FnMut(u32, u64) -> bool + Send + Sync + std::panic::UnwindSafe>,
);

impl std::fmt::Debug for CommandObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommandObserver")
    }
}

fn delegate_interrupt(command: Option<(u32, u64)>, grace: &mut Option<Instant>) -> bool {
    if let Some(end) = grace {
        return Instant::now() < *end;
    }
    let Some((pid, birth)) = command else {
        return false;
    };
    if machine::procs::signal_identity(pid, birth, machine::procs::Signal::USR1) == Ok(true) {
        *grace = Some(Instant::now() + GRACE);
        return true;
    }
    false
}

impl Started {
    /// Observe the exact command after the launcher has verified exec. The observer must be
    /// nonblocking and returns true once it no longer needs callbacks.
    pub fn observe_command(
        &mut self,
        observe: impl FnMut(u32, u64) -> bool + Send + Sync + std::panic::UnwindSafe + 'static,
    ) {
        self.progress = Some(CommandObserver(Box::new(observe)));
    }

    fn poll_command(&mut self, identity: Option<(u32, u64)>) {
        if let (Some((pid, birth)), Some(progress)) = (identity, self.progress.as_mut())
            && (progress.0)(pid, birth)
        {
            self.progress = None;
        }
    }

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
        read_ack(&self.ack, self.registration.seq)
            .ok()
            .flatten()
            .and_then(|ack| command_of(&ack.start))
    }

    /// Waits for the run to end, sampling its memory, then confirms that its slice is empty and
    /// reads what the slice measured. A run whose end cannot be told, or whose slice still holds a
    /// process, is FG8011, exit 3: its lease stays for as long as that is so.
    pub fn wait(self) -> fastgate_diag::Result<Finished> {
        self.wait_with(|| None, || false, |_| {}, ReceiptOwner::Waiter(0))
    }

    /// Ask the supervisor to retire on deadline and keep the registration when retirement is not
    /// established. Only a settled, clean return can supply a completion receipt.
    pub fn wait_until(self, cutoff: MonotonicDeadline) -> fastgate_diag::Result<Finished> {
        self.wait_with(|| Some(cutoff), || false, |_| {}, ReceiptOwner::Waiter(0))
    }

    /// Waits through a caller's terminal interrupt, asking the launcher to retire its tree.
    pub fn wait_observed(
        self,
        interrupt: &super::Interrupt,
        observe: impl FnMut(&std::path::Path),
    ) -> fastgate_diag::Result<Finished> {
        self.wait_observed_with_exit(interrupt, 0, observe)
    }

    /// Wait for an internal worker that encodes success in a private exit code. The code
    /// alone cannot prove success after the kernel reports a hit on the hard memory cap.
    pub fn wait_observed_with_exit(
        self,
        interrupt: &super::Interrupt,
        success_code: i32,
        observe: impl FnMut(&std::path::Path),
    ) -> fastgate_diag::Result<Finished> {
        self.wait_with(
            || None,
            || interrupt.requested(),
            observe,
            ReceiptOwner::Waiter(success_code),
        )
    }

    /// Let a verified coordinator stop its workers and write a partial receipt.
    /// The queue still stops the entire tree if that does not complete within its grace.
    pub fn wait_for_coordinator(
        self,
        interrupt: &super::Interrupt,
        observe: impl FnMut(&Path),
    ) -> fastgate_diag::Result<Finished> {
        self.wait_with(
            || None,
            || interrupt.requested(),
            observe,
            ReceiptOwner::Coordinator,
        )
    }

    fn wait_with(
        mut self,
        cutoff: impl Fn() -> Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        observe: impl FnMut(&std::path::Path),
        receipt: ReceiptOwner,
    ) -> fastgate_diag::Result<Finished> {
        let coordinated = matches!(receipt, ReceiptOwner::Coordinator);
        let (status, sampled, startup_end) =
            match self.poll(&cutoff, &interrupted, observe, coordinated) {
                Ok(ended) => {
                    fastgate_base::trace::mark_launcher_exit();
                    ended
                }
                Err(d) => {
                    let _ = std::thread::Builder::new().spawn(move || self.child.wait());
                    return Err(d);
                }
            };
        let cutoff = cutoff();
        let cutoff = if matches!(receipt, ReceiptOwner::Observed) {
            cutoff.map(cutoff::cap_retirement)
        } else {
            cutoff
        };
        let ack = bounded_io::within_cutoff(cutoff, || read_ack(&self.ack, self.registration.seq))
            .map_err(|why| self.unknown(&why))?;
        let startup_deadline = match (receipt, ack.as_ref().map(|ack| &ack.start)) {
            (ReceiptOwner::Observed, _) | (_, Some(Start::Started(..))) => None,
            _ => Some(startup_end),
        };
        if startup_deadline.is_some_and(|end| Instant::now() >= end) {
            let wall_ms = fastgate_base::time::millis(self.began.elapsed());
            let outcome = ended(ack.as_ref(), status, |why| self.unknown(why))?;
            // The terminal receipt proves the command did not start. Leave retirement and
            // removal of the receipt to recovery, which has its own budget.
            return Ok(self.report(ack, outcome, wall_ms, MemoryReport::default()));
        }
        let deadline = match (
            cutoff.and_then(MonotonicDeadline::instant),
            startup_deadline,
        ) {
            (Some(caller), Some(startup)) => Some(caller.min(startup)),
            (caller, startup) => caller.or(startup),
        };
        fastgate_base::bounded_io::within(deadline, || {
            self.finish(status, sampled, ack, deadline, receipt, &interrupted)
        })
    }

    fn finish(
        self,
        status: std::process::ExitStatus,
        sampled: Option<SampledSlice>,
        ack: Option<Ack>,
        deadline: Option<Instant>,
        receipt: ReceiptOwner,
        asked: &dyn Fn() -> bool,
    ) -> fastgate_diag::Result<Finished> {
        let _retire = fastgate_base::trace::span("scope_retire");
        let wall_ms = fastgate_base::time::millis(self.began.elapsed());
        let peak = sampled.as_ref().and_then(|sample| sample.peak);
        let recorder = sampled.as_ref().map(|sample| sample.recorder);
        let mut retired = self.settle(
            deadline,
            sampled,
            interrupted(ack.as_ref(), status),
            ack.as_ref().and_then(|ack| ack.memory.as_ref()),
            asked,
        )?;
        let settled_peak = retired
            .as_ref()
            .and_then(|retired| retired.kernel_memory_peak);
        let slice_oom = retired
            .as_ref()
            .is_some_and(|retired| matches!(retired.oom, Some(LauncherOom::SliceCap(_))));
        let failed_scope = retired
            .as_mut()
            .and_then(|retired| retired.failed_scope.take());
        let (mut ended, memory) = self.verdict(retired, ack.as_ref(), status, receipt)?;
        if let Some(recorder) = recorder {
            recorder.annotate(&mut ended);
        }
        let a = self.store.admission_for_start(deadline)?;
        let record = self.store.registered_launch(&self.registration)?;
        let consistent = ack.as_ref().is_none_or(|ack| agreed_exit(ack, status));
        let hard_memory_limit = self.owns
            && consistent
            && cap_event(ack.as_ref(), memory, slice_oom)
            && !asked()
            && self
                .store
                .cancelled(&self.registration)
                .is_ok_and(|cancelled| !cancelled);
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
        remove_receipt(&self.ack, self.owns && self.slice.is_none());
        if let Some(failed_scope) = failed_scope {
            failed_scope.reset();
        }
        let measured = measured(&ended, memory, peak, wall_ms);
        let cap_at_peak = memory
            .and_then(|memory| memory.cap_at_peak)
            .filter(|_| matches!(ended, Ended::Exited(status) if status.code() == Some(1)));
        let kernel_memory_peak = memory
            .and_then(|memory| memory.kernel_memory_peak)
            .max(settled_peak);
        let memory = MemoryReport {
            measured,
            cap_at_peak,
            hard_memory_limit,
            memory_max_events: memory.map_or(0, |sample| sample.max),
            payload_status: ack.as_ref().filter(|_| consistent).and_then(|ack| ack.end),
            kernel_memory_peak,
        };
        Ok(self.report(ack, ended, wall_ms, memory))
    }

    fn verdict<'a>(
        &self,
        retired: Option<RetiredSlice>,
        ack: Option<&'a Ack>,
        status: std::process::ExitStatus,
        receipt: ReceiptOwner,
    ) -> fastgate_diag::Result<(Ended, Option<&'a SliceMemory>)> {
        if let Some(oom) = retired.as_ref().and_then(|retired| retired.oom.as_ref()) {
            let ended = match oom {
                LauncherOom::SliceCap(oom) => hard_cap_oom(*oom),
                LauncherOom::Scope => {
                    Ended::Retired("systemd recorded an OOM kill in the launcher scope".into())
                }
            };
            return Ok((ended, None));
        }
        let memory = self.terminal_memory(retired.as_ref().map(|retired| &retired.owner), ack)?;
        let (kills, local_oom, max) = memory.map_or((0, 0, 0), |memory| {
            (memory.kills, memory.local_oom, memory.max)
        });
        let result = ended(ack, status, |why| self.unknown(why));
        let ended = judge_memory(result, kills, local_oom, max, receipt.success_code())?;
        Ok((ended, memory))
    }

    fn report(
        self,
        ack: Option<Ack>,
        ended: Ended,
        wall_ms: u64,
        memory: MemoryReport,
    ) -> Finished {
        Finished {
            ended,
            payload_status: memory.payload_status,
            wall_ms,
            payload_timing: ack.as_ref().and_then(|a| a.payload_timing),
            measured: memory.measured,
            kernel_memory_peak: memory.kernel_memory_peak,
            left: ack.as_ref().map_or(0, |a| a.left),
            handoff_wait: ack.as_ref().and_then(|a| a.handoff_wait.clone()),
            write_cap: ack.as_ref().and_then(|a| a.write_cap),
            temp: ack.and_then(|a| a.temp),
            unmeasured: match &self.slice {
                None => Some(super::FALLBACK_WARNING.to_owned()),
                Some(_) => Some("its memory was not sampled while it ran".to_owned()),
            }
            .filter(|_| memory.measured.is_none()),
            warnings: self.warnings,
            cap_at_peak: memory.cap_at_peak,
            hard_memory_limit: memory.hard_memory_limit,
            memory_max_events: memory.memory_max_events,
        }
    }

    /// Waits for the launcher to exit, sampling the slice's memory. A launcher that has not
    /// acknowledged its command by the startup deadline cannot keep the caller waiting.
    fn poll(
        &mut self,
        cutoff: impl Fn() -> Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        observe: impl FnMut(&Path),
        coordinated: bool,
    ) -> fastgate_diag::Result<(std::process::ExitStatus, Option<SampledSlice>, Instant)> {
        let pidfd = machine::procs::pin(self.child.id()).map_err(|why| self.unknown(&why))?;
        let result = bounded_io::within_cutoff(cutoff(), || {
            self.poll_launcher(&pidfd, cutoff, interrupted, observe, coordinated)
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
        pidfd: &Pinned,
        cutoff: impl Fn() -> Option<MonotonicDeadline>,
        interrupted: impl Fn() -> bool,
        mut observe: impl FnMut(&Path),
        coordinated: bool,
    ) -> fastgate_diag::Result<(std::process::ExitStatus, Option<SampledSlice>, Instant)> {
        let mut sampled = None;
        let opening = self.startup.opening_deadline()?;
        let mut startup = Startup::Opening(opening);
        let memory = self.startup.memory.deadline()?;
        let mut asked = false;
        let mut command = None;
        let mut coordinator_grace = None;
        loop {
            let end = cutoff();
            let polled = bounded_io::within_cutoff(end, || -> fastgate_diag::Result<_> {
                self.check_poll_cutoff(end)?;
                self.pin_launcher_scope();
                self.answer_foreground()?;
                if !asked
                    && interrupted()
                    && !(coordinated && delegate_interrupt(command, &mut coordinator_grace))
                {
                    asked = self.ask_retirement(pidfd, cutoff())?;
                }
                if self.foreground.is_none()
                    && let Some(slice) = &self.slice
                {
                    observe(&slice.dir());
                    self.sample_slice(slice, startup, &mut sampled);
                }
                self.poll_command(command);
                if self.launcher_exited(pidfd, cutoff())? {
                    if let Some(sample) = &mut sampled {
                        sample.recorder.observe_exit();
                    }
                    return Ok(true);
                }
                self.check_poll_cutoff(cutoff())?;
                if !matches!(startup, Startup::Executed) {
                    (startup, command) = self.observe_startup(startup, memory, cutoff())?;
                }
                Ok(false)
            })?;
            if polled {
                self.poll_command(command);
                let status = self
                    .child
                    .wait()
                    .map_err(|e| io(&self.ack, "waited for", &e))?;
                let watchdog = startup.deadline().unwrap_or(opening);
                return Ok((
                    status,
                    sampled,
                    memory.map_or(watchdog, |end| end.min(watchdog)),
                ));
            }
        }
    }

    /// Pins the launcher's scope as soon as the run owns its slice, in every startup phase and
    /// in the foreground, and has this process, which runs outside the scope, watch it: the
    /// launcher's own watch runs inside the scope and ends with the launcher when the kernel kills
    /// it first. A try that fails is tried again on the next poll; a launcher that ended before
    /// any try leaves no pin, and its loss stays unexplained.
    fn pin_launcher_scope(&mut self) {
        if self.launcher_scope.is_some() {
            return;
        }
        let Some(slice) = &self.slice else {
            return;
        };
        let Ok(record) = self.store.registered_launch(&self.registration) else {
            return;
        };
        if !matches!(record.slice_ownership, SliceOwnership::Owned { .. }) {
            return;
        }
        let Ok((_, pin)) = slice.bind_pinned(&record.slice_ownership) else {
            return;
        };
        let Some(scope) = slice.pin_launcher_scope(&pin, self.child.id()) else {
            return;
        };
        // The launcher's own watch still guards the scope if this one cannot start.
        let _ = slice.watch_launcher_scope(&scope);
        self.launcher_scope = Some(scope);
    }

    fn answer_foreground(&mut self) -> fastgate_diag::Result<()> {
        if let Some(foreground) = &self.foreground
            && foreground
                .answer(self.child.id())
                .map_err(|e| self.unknown(&format!("foreground authorization failed: {e}")))?
        {
            self.foreground = None;
        }
        Ok(())
    }

    fn ask_retirement(
        &self,
        pidfd: &Pinned,
        cutoff: Option<MonotonicDeadline>,
    ) -> fastgate_diag::Result<bool> {
        bounded_io::within_cutoff(cutoff, || {
            if self.foreground.is_none() {
                self.request_interrupt(pidfd, cutoff.and_then(MonotonicDeadline::instant))?;
                return Ok(true);
            }
            if super::ack::launcher_ready(&self.ack, self.registration.seq)
                .map_err(|why| self.unknown(&why))?
            {
                // Once the handler is ready, the watcher can stop the launcher without admission.
                self.signal_launcher(pidfd)?;
                return Ok(true);
            }
            Ok(false)
        })
    }

    fn launcher_exited(
        &self,
        pidfd: &Pinned,
        cutoff: Option<MonotonicDeadline>,
    ) -> fastgate_diag::Result<bool> {
        self.check_poll_cutoff(cutoff)?;
        let wait = cutoff.map_or(POLL, |end| end.remaining().min(POLL));
        let exited = match &self.foreground {
            Some(foreground) => foreground
                .exited_within(pidfd, wait)
                .map_err(|e| e.to_string()),
            None => machine::procs::exited_within(pidfd, wait),
        };
        if matches!(exited, Ok(false)) {
            fastgate_base::trace::record_poll_wakeup();
        }
        exited.map_err(|why| self.unknown(&why))
    }

    fn observe_startup(
        &self,
        startup: Startup,
        memory: Option<Instant>,
        cutoff: Option<MonotonicDeadline>,
    ) -> fastgate_diag::Result<(Startup, Option<(u32, u64)>)> {
        let watchdog = startup.deadline().and_then(MonotonicDeadline::from_instant);
        let ack = bounded_io::within_cutoff(cutoff, || {
            bounded_io::within_cutoff(watchdog, || read_ack(&self.ack, self.registration.seq))
        })
        .map_err(|why| self.unknown(&why))?;
        self.check_poll_cutoff(cutoff)?;
        let start = ack.as_ref().map(|a| &a.start);
        let now = Instant::now();
        let startup = startup.observe(start, memory, now);
        if let Some(why) = startup.overdue(now) {
            return Err(self.unknown(why));
        }
        Ok((startup, start.and_then(command_of)))
    }

    fn sample_slice(&self, slice: &Slice, startup: Startup, sampled: &mut Option<SampledSlice>) {
        if sampled.is_none()
            && matches!(startup, Startup::Authorizing(_) | Startup::Executed)
            && let Ok(record) = self.store.registered_launch(&self.registration)
            && matches!(record.slice_ownership, SliceOwnership::Owned { .. })
            && let Ok((owner, pin)) = slice.bind_pinned(&record.slice_ownership)
        {
            *sampled = Some(SampledSlice {
                owner,
                pin,
                peak: None,
                recorder: recorder::Activity::default(),
            });
        }
        if let Some(sampled) = sampled {
            sampled.sample();
            if matches!(startup, Startup::Executed) {
                sampled.recorder.sample(&sampled.pin, &slice.name);
            }
        }
    }

    fn request_interrupt(
        &self,
        pidfd: &Pinned,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<()> {
        if !self.owns {
            // An inherited command has its own launcher but shares the parent's registration.
            return self.signal_launcher(pidfd);
        }
        let _admission = self.store.admission_for_start(deadline)?;
        self.store.registered_launch(&self.registration)?;
        if !self.store.cancelled(&self.registration)? {
            self.store
                .mark_cancel(&self.registration.run, Some(self.registration.seq))?;
        }
        Ok(())
    }

    fn check_poll_cutoff(&self, cutoff: Option<MonotonicDeadline>) -> fastgate_diag::Result<()> {
        if cutoff.is_some_and(MonotonicDeadline::expired) {
            return Err(self.unknown("the protected run reached its caller's deadline"));
        }
        Ok(())
    }

    fn signal_launcher(&self, pidfd: &Pinned) -> fastgate_diag::Result<()> {
        // Let an attached supervisor stop its tree. Killing it could abandon the command.
        machine::procs::send(pidfd, machine::procs::Signal::TERM)
            .map_err(|e| self.unknown(&format!("its launcher could not be interrupted: {e}")))
    }

    /// Gives the run's slice [`GRACE`] and then proves the pinned cgroup was removed.
    /// Return the identity used to check the launcher's terminal counters, and for a launcher
    /// that died before writing them, any OOM that the kernel or systemd recorded for this slice.
    pub(super) fn settle(
        &self,
        deadline: Option<Instant>,
        sampled: Option<SampledSlice>,
        interrupted_receipt: Option<&Ack>,
        terminal_memory: Option<&SliceMemory>,
        asked: &dyn Fn() -> bool,
    ) -> fastgate_diag::Result<Option<RetiredSlice>> {
        let Some(slice) = &self.slice else {
            return self.settle_without_slice(deadline);
        };
        let dir = slice.dir();
        let SampledSlice { owner, pin, .. } = self.pinned_sample(slice, sampled)?;
        let launcher = self.launcher_scope.as_ref();
        // A launcher lost to an OOM kill already shows it: the rest of the slice is stopped at
        // once, not given the grace a slice that may still empty on its own gets.
        let lost_to_memory =
            interrupted_receipt.is_some() && slice.launcher_lost_to_memory(&pin, launcher);
        let observation_error = if lost_to_memory {
            None
        } else {
            wait_for_empty(&dir, &pin, deadline)
        };
        // Read before the stop, which collects the slice and with it the counters.
        let oom = interrupted_receipt.map_or(Ok((None, None)), |ack| {
            let invocation = ack.scope_invocation.as_deref();
            slice.launcher_oom(&owner, &pin, invocation, launcher)
        });
        let kernel_memory_peak = if terminal_memory
            .is_some_and(|memory| memory.owner == owner && memory.kernel_memory_peak.is_some())
        {
            None
        } else {
            slice.settled_peak(&owner, &pin)
        };
        // The caller's interrupt or a cancel mark ends the wait after a failed manager call. An
        // unreadable mark keeps the wait going until its deadline.
        let stopped = || asked() || self.store.cancelled(&self.registration).unwrap_or(false);
        owner.stop_pinned(pin, &stopped).map_err(|mut error| {
            if let Some(observation_error) = observation_error {
                error.detail = format!("{}. Earlier {observation_error}", error.detail);
            }
            self.unproved_retirement(error)
        })?;
        let (oom, failed_scope) = oom.map_err(|why| self.unknown(&why))?;
        Ok(Some(RetiredSlice {
            owner,
            oom,
            failed_scope,
            kernel_memory_peak,
        }))
    }

    fn settle_without_slice(
        &self,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<Option<RetiredSlice>> {
        if !self.owns {
            return Ok(None);
        }
        // A unit can outlive its launcher for a moment: the kernel ends a closed Job's processes
        // after the launcher exits, so its presence reads as retiring for a bounded while.
        let limit = Instant::now() + SETTLE;
        let limit = deadline.map_or(limit, |end| end.min(limit));
        loop {
            let a = self.store.admission_for_start(deadline)?;
            let record = self.store.registered_launch(&self.registration)?;
            let presence = self.store.launch_presence(&record);
            drop(a);
            match presence {
                Presence::Absent => return Ok(None),
                Presence::Present | Presence::Retiring if Instant::now() < limit => {
                    fastgate_base::trace::record_poll_wakeup();
                    std::thread::sleep(POLL);
                }
                Presence::Present | Presence::Retiring => {
                    return Err(self.unknown("its group has not retired"));
                }
                Presence::Unknown(why) => return Err(self.unknown(&why)),
            }
        }
    }

    fn pinned_sample(
        &self,
        slice: &Slice,
        sampled: Option<SampledSlice>,
    ) -> fastgate_diag::Result<SampledSlice> {
        if let Some(sampled) = sampled {
            return Ok(sampled);
        }
        let record = self.store.registered_launch(&self.registration)?;
        let (owner, pin) = slice.bind_pinned(&record.slice_ownership).map_err(|why| {
            self.unproved_retirement(RetirementError::new(RetirementStage::Pin, why))
        })?;
        Ok(SampledSlice {
            owner,
            pin,
            peak: None,
            recorder: recorder::Activity::default(),
        })
    }

    fn terminal_memory<'a>(
        &self,
        owner: Option<&SliceOwnership>,
        ack: Option<&'a Ack>,
    ) -> fastgate_diag::Result<Option<&'a SliceMemory>> {
        let Some(owner) = owner else {
            return Ok(None);
        };
        let ack =
            ack.ok_or_else(|| self.unknown("the launcher did not acknowledge the command"))?;
        if ack.end.is_none() && matches!(ack.start, Start::Cancelled | Start::Failed(_)) {
            return Ok(None);
        }
        let memory = ack.memory.as_ref().ok_or_else(|| {
            self.unknown(
                ack.trouble
                    .as_deref()
                    .unwrap_or("the launcher left no final OOM evidence"),
            )
        })?;
        if &memory.owner != owner {
            return Err(
                self.unknown("the final OOM evidence belongs to a different slice invocation")
            );
        }
        Ok(Some(memory))
    }

    fn unproved_retirement(&self, error: RetirementError) -> Box<Diagnostic> {
        self.unknown(&format!(
            "retirement was not proved for this run's owned slice at {error}"
        ))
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

/// The memory counters passed here belong to the verified retired slice and its direct launcher
/// scope. A descendant's lower cap and an OOM victim without a local event do not prove this cap.
fn cap_event(ack: Option<&Ack>, memory: Option<&SliceMemory>, slice_oom: bool) -> bool {
    let Some(ack) = ack else {
        return false;
    };
    if !matches!(ack.start, Start::Started(..)) || ack.interrupted || ack.trouble.is_some() {
        return false;
    }
    slice_oom
        || memory.is_some_and(|memory| {
            memory.local_oom > 0 || (memory.max > 0 && memory.kills == 0 && ack.retired.is_none())
        })
}

/// The receipt of a launcher that started the command and then failed before writing its end.
fn interrupted(ack: Option<&Ack>, status: std::process::ExitStatus) -> Option<&Ack> {
    ack.filter(|ack| {
        !status.success() && matches!(ack.start, Start::Started(..)) && ack.end.is_none()
    })
}

fn wait_for_empty(dir: &Path, held: &Pin, deadline: Option<Instant>) -> Option<RetirementError> {
    let grace = Instant::now() + GRACE;
    let end = deadline.map_or(grace, |end| end.min(grace));
    let mut observation_error = None;
    loop {
        match crate::machine::units::systemd::lease::presence::populated_owned(dir, held) {
            Ok(false) => break,
            Ok(true) => {}
            Err(why) => {
                observation_error.get_or_insert_with(|| {
                    RetirementError::new(RetirementStage::PopulationRead, why)
                });
            }
        }
        if Instant::now() >= end {
            break;
        }
        fastgate_base::trace::record_poll_wakeup();
        std::thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
    }
    observation_error
}

/// How the run ended, after validating the launcher's record and exit together.
fn ended(
    ack: Option<&Ack>,
    status: std::process::ExitStatus,
    unknown: impl Fn(&str) -> Box<Diagnostic>,
) -> fastgate_diag::Result<Ended> {
    let ack = ack.ok_or_else(|| unknown("its launcher did not acknowledge the command"))?;
    if let Some(why) = &ack.trouble {
        return Err(unknown(why));
    }
    if !agreed_exit(ack, status) {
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

fn agreed_exit(ack: &Ack, status: std::process::ExitStatus) -> bool {
    ack.end
        .is_none_or(|end| status.code() == Some(super::supervise::exit_code(end)))
}

fn measured(
    ended: &Ended,
    memory: Option<&SliceMemory>,
    peak: Option<u64>,
    wall_ms: u64,
) -> Option<Measured> {
    let cpu_usec = match ended {
        Ended::Exited(_) | Ended::Retired(_) => memory?.cpu_usec,
        _ => return None,
    };
    Some(Measured {
        at_ms: now_ms(),
        peak: peak_of(peak)?,
        cpu_usec,
        wall_ms,
    })
}

fn judge_memory(
    result: fastgate_diag::Result<Ended>,
    kills: u64,
    local_oom: u64,
    max: u64,
    success_code: i32,
) -> fastgate_diag::Result<Ended> {
    if local_oom > 0 {
        return Ok(hard_cap_oom(local_oom));
    }
    match result {
        Err(_) if kills > 0 => Ok(Ended::Retired(kernel_oom(kills))),
        Ok(Ended::Exited(status))
            if max > 0 && kills == 0 && status.code() == Some(success_code) =>
        {
            // The kernel can deny an allocation at the cap without recording an OOM.
            // A passing exit code cannot distinguish that denial from successful reclaim.
            Ok(Ended::Retired(format!(
                "the run hit its hard memory cap ({max} max events) and its exit status could not prove completion. Check the configured memory share or `fastgate queue exec --memory`"
            )))
        }
        result => result.map(|ended| memory_outcome(ended, kills)),
    }
}

fn hard_cap_oom(oom: u64) -> Ended {
    Ended::Retired(format!(
        "an allocation hit the run's hard memory cap (OOM count {oom}). Check the configured memory share or `fastgate queue exec --memory`"
    ))
}

fn memory_outcome(ended: Ended, kills: u64) -> Ended {
    if kills == 0 || matches!(ended, Ended::Retired(_)) {
        return ended;
    }
    Ended::Retired(kernel_oom(kills))
}

fn kernel_oom(kills: u64) -> String {
    format!(
        "the kernel recorded {kills} OOM kill(s) in the run; the run limit, an enclosing cap, or host memory may have caused it"
    )
}

/// The run's peak from its samples: only ever the sampled use less the cache the kernel can drop,
/// the measure every ask is made in, never the kernel's own peak, which counts that cache. With
/// no sample above zero the run is not measured.
fn peak_of(sampled: Option<u64>) -> Option<u64> {
    sampled.filter(|p| *p > 0)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::launch::ack::{AckFile, reserve_ack};
    use crate::launch::tests::{Monitor, planned};
    use crate::launch::watch::OPENING_TIMEOUT;
    use crate::store::Store;
    use fastgate_schedule::model::Registration;
    use rustix::fd::OwnedFd;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::ExitStatus;

    fn fixture_waiter(
        store: Store,
        registration: Registration,
        slice: Slice,
        ack: PathBuf,
    ) -> Started {
        let mut child = std::process::Command::new("/bin/true")
            .spawn()
            .expect("fixture launcher");
        child.wait().expect("launcher exited");
        Started {
            child,
            store,
            registration,
            owns: true,
            slice: Some(slice),
            ack,
            began: Instant::now(),
            startup: crate::launch::StartTimers::begin(crate::launch::StartWindow::No),
            foreground: None,
            progress: None,
            launcher_scope: None,
            warnings: Vec::new(),
        }
    }

    fn terminal_ack(path: &Path, seq: u64, evidence: Option<&SliceMemory>) -> Ack {
        AckFile::authorize(path, seq, None).expect("authorize");
        let mut receipt = AckFile::claim(path, seq, None).expect("claim terminal receipt");
        receipt.line("started 7 12").expect("record start");
        receipt
            .end(ExitStatus::from_raw(0), evidence, None)
            .expect("record end");
        drop(receipt);
        read_ack(path, seq).expect("read receipt").expect("started")
    }

    #[test]
    fn a_verified_terminal_sample_survives_collection_before_settle() {
        let root = tempfile::tempdir().expect("fixture");
        let (store, lease, slice) = planned(root.path());
        let registration = lease.record().ticket.registration();
        let ack_path = reserve_ack(&store, &registration).expect("reserve");
        let monitor = Monitor::accepted(&slice, ack_name(&ack_path), 256 << 20, 100);
        let (owner, pin) = slice
            .bind_pinned(&monitor.owner)
            .expect("pin the actual slice");
        let evidence = slice
            .final_memory(&owner, &pin, None)
            .expect("verify before collection");
        let ack = terminal_ack(&ack_path, registration.seq, Some(&evidence));
        assert_eq!(ack.memory.as_ref(), Some(&evidence));
        let mut record = store
            .registered_launch(&registration)
            .expect("launch record");
        record.ack = Some(ack_name(&ack_path).into());
        record.slice_ownership = owner.clone();
        let admission = store.admission().expect("admission");
        store
            .write_launch(&admission, &registration.run, &record)
            .expect("publish owner");
        drop(admission);

        owner
            .stop_pinned(pin.try_clone().expect("second pin"), &|| false)
            .expect("systemd collects the slice");
        assert!(
            !slice.dir().exists(),
            "the waiter cannot query the old counters"
        );
        assert!(
            slice.final_memory(&owner, &pin, None).is_err(),
            "the original counters are gone"
        );
        let waiter = fixture_waiter(store, registration, slice.clone(), ack_path);
        let finished = waiter
            .finish(
                ExitStatus::from_raw(0),
                Some(SampledSlice {
                    owner,
                    pin,
                    peak: Some(4096),
                    recorder: recorder::Activity::default(),
                }),
                Some(ack),
                None,
                ReceiptOwner::Waiter(0),
                &|| false,
            )
            .expect("the verified terminal receipt keeps the original verdict");
        assert_eq!(finished.ended, Ended::Exited(ExitStatus::from_raw(0)));
    }

    /// A slice whose original cgroup was collected and whose path now holds a live replacement
    /// that reports seven local OOM events.
    struct Replaced {
        store: Store,
        registration: Registration,
        slice: Slice,
        dir: PathBuf,
        original: SampledSlice,
        replacement: SliceMemory,
    }

    fn replaced_slice(root: &Path) -> Replaced {
        let (store, lease, slice) = planned(root);
        let registration = lease.record().ticket.registration();
        let dir = root.join("slice");
        let slice = slice.at_fixture_dir(dir.clone());
        let invocation = "123456789abcdef0123456789abcdef0";
        let (pin, owner) = fixture_group(&dir, 0, invocation);
        std::fs::remove_dir_all(&dir).expect("systemd collects the original slice");
        let invocation = "abcdef0123456789abcdef0123456789";
        let (_live, replacement) = fixture_group(&dir, 7, invocation);
        std::fs::write(dir.join("cgroup.events"), "populated 1\n").expect("replacement is live");
        let original = SampledSlice {
            owner,
            pin,
            peak: Some(4096),
            recorder: recorder::Activity::default(),
        };
        let replacement = SliceMemory {
            owner: replacement,
            kills: 7,
            local_oom: 0,
            local_max: 0,
            max: 0,
            cpu_usec: None,
            kernel_memory_peak: None,
            cap_at_peak: None,
        };
        Replaced {
            store,
            registration,
            slice,
            dir,
            original,
            replacement,
        }
    }

    fn fixture_group(dir: &Path, kills: u64, invocation: &str) -> (OwnedFd, SliceOwnership) {
        std::fs::create_dir(dir).expect("fixture cgroup");
        let events = format!("max {kills}\noom {kills}\noom_kill {kills}\n");
        std::fs::write(dir.join("memory.events.local"), events).expect("fixture cap events");
        let pin = OwnedFd::from(std::fs::File::open(dir).expect("pin fixture cgroup"));
        let stat = rustix::fs::fstat(&pin).expect("fixture cgroup identity");
        let owner = SliceOwnership::Owned {
            device: stat.st_dev,
            inode: stat.st_ino,
            invocation: invocation.to_owned(),
        };
        (pin, owner)
    }

    #[test]
    fn settling_an_unlinked_slice_cannot_take_oom_evidence_from_its_replacement() {
        let root = tempfile::tempdir().expect("fixture");
        let Replaced {
            store,
            registration,
            slice,
            dir,
            original,
            replacement,
        } = replaced_slice(root.path());
        let ack_path = reserve_ack(&store, &registration).expect("reserve");
        let ack = terminal_ack(&ack_path, registration.seq, Some(&replacement));
        let missing_path = reserve_ack(&store, &registration).expect("reserve missing evidence");
        let missing = terminal_ack(&missing_path, registration.seq, None);
        let waiter = fixture_waiter(store, registration, slice, ack_path);
        let settled = waiter
            .settle(None, Some(original), None, None, &|| false)
            .expect("the original descriptor was unlinked");
        let owner = settled.as_ref().map(|retired| &retired.owner);
        let fault = waiter
            .terminal_memory(owner, Some(&ack))
            .expect_err("replacement counters cannot supply a verdict");
        assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
        assert_eq!(fault.code.exit.code(), 3);
        assert!(
            fault.cause.contains("different slice invocation"),
            "{fault:?}"
        );
        let fault = waiter
            .terminal_memory(owner, Some(&missing))
            .expect_err("missing counters cannot supply a verdict");
        assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
        assert_eq!(fault.code.exit.code(), 3);
        assert_eq!(
            std::fs::read_to_string(dir.join("memory.events.local")).unwrap(),
            "max 7\noom 7\noom_kill 7\n"
        );
    }

    #[test]
    fn a_killed_launcher_cannot_take_oom_evidence_from_a_replacement_slice() {
        let root = tempfile::tempdir().expect("fixture");
        let fixture = replaced_slice(root.path());
        let ack_path = reserve_ack(&fixture.store, &fixture.registration).expect("reserve");
        AckFile::authorize(&ack_path, fixture.registration.seq, None).expect("authorize");
        let mut receipt =
            AckFile::claim(&ack_path, fixture.registration.seq, None).expect("claim receipt");
        let invocation = "0123456789abcdef0123456789abcdef";
        let line = crate::launch::ack::started_line(7, 12, Some(invocation));
        receipt.line(&line).expect("record start");
        drop(receipt);
        let ack = read_ack(&ack_path, fixture.registration.seq)
            .expect("read receipt")
            .expect("started");
        assert_eq!(ack.scope_invocation.as_deref(), Some(invocation));
        assert!(ack.end.is_none(), "the launcher died before its sample");
        let waiter = fixture_waiter(fixture.store, fixture.registration, fixture.slice, ack_path);
        let fault = waiter
            .finish(
                ExitStatus::from_raw(9),
                Some(fixture.original),
                Some(ack),
                None,
                ReceiptOwner::Waiter(0),
                &|| false,
            )
            .expect_err("neither the replacement nor an absent scope proves an OOM");
        assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
        assert!(fault.cause.contains("no final OOM evidence"), "{fault:?}");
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
            scope_invocation: None,
            retired: None,
            write_cap: None,
            temp: None,
            handoff_wait: None,
            interrupted: false,
            trouble: Some("tree unavailable".to_owned()),
            left: 0,
            end: Some(zero),
            payload_timing: None,
            memory: None,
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
    fn a_local_oom_without_a_kill_invalidates_both_worker_exit_codes() {
        use std::os::unix::process::ExitStatusExt;
        for code in [0, 1] {
            let worker = std::process::ExitStatus::from_raw(code << 8);
            let result = judge_memory(Ok(Ended::Exited(worker)), 0, 1, 0, 0).expect("settled");
            assert!(matches!(
                result,
                Ended::Retired(why) if why.contains("--memory") && why.contains("OOM count 1")
            ));
        }
    }

    #[test]
    fn an_ambiguous_hard_cap_event_cannot_authorize_provisional_success() {
        let encoded_pass = ExitStatus::from_raw(64 << 8);
        let verdict = judge_memory(Ok(Ended::Exited(encoded_pass)), 0, 0, 1, 64).unwrap();
        assert!(matches!(verdict, Ended::Retired(_)), "{verdict:?}");
        let ordinary = judge_memory(Ok(Ended::Exited(encoded_pass)), 0, 0, 1, 0).unwrap();
        assert!(matches!(ordinary, Ended::Exited(exit) if exit == encoded_pass));
    }

    #[test]
    fn a_zero_exit_after_a_cap_hit_does_not_prove_a_pass() {
        let root = tempfile::tempdir().expect("fixture");
        let fixture = replaced_slice(root.path());
        let ack_path = reserve_ack(&fixture.store, &fixture.registration).expect("reserve");
        let owner = fixture.original.owner;
        let evidence = SliceMemory {
            owner: owner.clone(),
            kills: 0,
            local_oom: 0,
            local_max: 0,
            max: 7,
            cpu_usec: None,
            kernel_memory_peak: None,
            cap_at_peak: None,
        };
        let ack = terminal_ack(&ack_path, fixture.registration.seq, Some(&evidence));
        let waiter = fixture_waiter(fixture.store, fixture.registration, fixture.slice, ack_path);
        let (result, _) = waiter
            .verdict(
                Some(RetiredSlice {
                    owner,
                    oom: None,
                    failed_scope: None,
                    kernel_memory_peak: None,
                }),
                Some(&ack),
                ExitStatus::from_raw(0),
                ReceiptOwner::Waiter(0),
            )
            .expect("verified receipt");
        assert!(matches!(
            result,
            Ended::Retired(why) if why.contains("7 max events") && why.contains("--memory")
        ));
    }

    #[test]
    fn a_verified_max_event_counts_even_when_the_command_exits_nonzero() {
        let root = tempfile::tempdir().expect("fixture");
        let fixture = replaced_slice(root.path());
        let ack_path = reserve_ack(&fixture.store, &fixture.registration).expect("reserve");
        let code = ExitStatus::from_raw(7 << 8);
        let mut memory = SliceMemory {
            owner: fixture.original.owner,
            kills: 0,
            local_oom: 0,
            local_max: 0,
            max: 7,
            cpu_usec: None,
            kernel_memory_peak: None,
            cap_at_peak: None,
        };
        let mut ack = terminal_ack(&ack_path, fixture.registration.seq, Some(&memory));
        ack.end = Some(code);
        assert!(cap_event(Some(&ack), Some(&memory), false));

        ack.retired = Some("the floor stopped holding".into());
        assert!(!cap_event(Some(&ack), Some(&memory), false));
        ack.retired = None;
        memory.kills = 1;
        assert!(!cap_event(Some(&ack), Some(&memory), false));

        ack.interrupted = true;
        assert!(!cap_event(Some(&ack), None, true));
    }

    #[test]
    fn a_successful_wrapper_with_a_local_victim_is_unjudged_without_a_cap_hit() {
        let clean = Ended::Exited(ExitStatus::from_raw(0));
        assert_eq!(
            judge_memory(Ok(clean.clone()), 0, 0, 0, 0).expect("settled"),
            clean
        );
        let verdict = judge_memory(Ok(clean), 1, 0, 0, 0).expect("settled");
        assert!(matches!(verdict, Ended::Retired(why) if why.contains("OOM kill")));
    }

    #[test]
    fn max_events_prevent_a_zero_exit_from_proving_completion() {
        let ended =
            judge_memory(Ok(Ended::Exited(ExitStatus::from_raw(0))), 0, 0, 7, 0).expect("settled");
        assert!(matches!(ended, Ended::Retired(why) if why.contains("7 max events")));
    }

    #[test]
    fn a_run_with_no_sample_is_not_measured() {
        assert_eq!(peak_of(None), None);
        assert_eq!(peak_of(Some(0)), None);
        assert_eq!(peak_of(Some(5)), Some(5));
    }
}
