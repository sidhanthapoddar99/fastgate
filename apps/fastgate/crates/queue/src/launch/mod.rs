//! Starting a run's command, and waiting for it to end.
//!
//! The command starts through fastgate's own launcher, `fastgate __launch`: in the run's scope
//! when this user has a systemd user manager, else in a process group of its own. The launcher
//! looks for a cancel, starts the command, and stays its parent: it writes an acknowledgement of
//! what came of the start and of how the command ended, and while the run lives it keeps the floor
//! and ends the whole tree on a cancel. So the starter always knows whether the command ran, never
//! starts it a second time, and a starter that is gone takes no watch with it. Each stage is
//! recorded under the admission lock, so a cancel either finds the command where it runs, or is
//! seen before the command starts.
//!
//! No lease descriptor reaches the command: the starter holds the lease's lock, and once it is
//! gone the run's slice, or the launcher's group, keeps the lease for as long as anything of the
//! run is left.

mod ack;
mod handoff;
mod job;
mod job_interrupt;
mod lane_start;
mod launcher;
mod supervise;
pub(crate) mod temp;
mod worker;
pub use ack::HandoffWait;
pub use temp::{FreshTemp, TempDirectories, TempUsage};
mod timing;
mod wait;
mod watch;

use ack::{Ack, AckFile, Start, read_ack, reserve_ack};
pub use job::RetiredJob;
pub use job_interrupt::InvocationInterrupt;
pub use launcher::launcher;
pub use timing::PayloadTiming;
pub(crate) use watch::start_block;
use watch::{StartTimers, StartWindow};
pub use watch::{StartWait, Watch};
pub(crate) use watch::{check_start, check_time};

use crate::bounded_io::MonotonicDeadline;
use crate::history::Measured;
use crate::lease::Lease;
use crate::model::{Registration, RunId};
use crate::scope::{self, MemoryHigh, Slice, SliceOwnership};
use crate::store::{Stage, Store};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_process::client::RunError;
use fastgate_process::process::scope::RetirementError;
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// Why a fallback run is unmeasured and what its process group cannot retain on launcher loss.
pub const FALLBACK_WARNING: &str = "process-group containment is in use without systemd. A detached process can outlive a killed launcher";

/// A caller that needs to wait for its command to retire after interruption.
pub struct Interrupt {
    asked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    signals: Vec<signal_hook::SigId>,
}

const STOP_SIGNALS: [std::ffi::c_int; 3] = [
    signal_hook::consts::SIGTERM,
    signal_hook::consts::SIGINT,
    signal_hook::consts::SIGHUP,
];

impl Interrupt {
    /// The Linux signal mask for the dispositions replaced by `catch`.
    pub fn caught_signal_mask() -> u64 {
        STOP_SIGNALS
            .iter()
            .fold(0, |mask, signal| mask | 1 << (signal - 1))
    }

    pub fn catch() -> std::io::Result<Self> {
        let mut flag = Self::manual();
        for signal in STOP_SIGNALS {
            let id = signal_hook::flag::register(signal, flag.asked.clone())?;
            flag.signals.push(id);
        }
        Ok(flag)
    }

    /// Create a request scoped to one operation without changing signal dispositions.
    pub fn manual() -> Self {
        Self {
            asked: Default::default(),
            signals: Vec::new(),
        }
    }

    /// Ask the operation watching this flag to stop and prove its own retirement.
    pub fn request(&self) {
        self.asked.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn requested(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        for id in self.signals.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

/// The hidden command that starts a run's command.
pub const LAUNCHER: &str = "__launch";

/// How often a running command's memory is sampled.
const POLL: Duration = Duration::from_millis(100);

/// How long the run's slice may keep processes after its command exits, for a program that
/// finishes writing in the background, before they are stopped.
pub const GRACE: Duration = Duration::from_secs(3);

/// What came of asking to start the command.
#[derive(Debug)]
pub enum Launch {
    /// A cancel arrived first, and the command was never started.
    Cancelled,
    Started(Box<Started>),
}

/// A started command.
#[derive(Debug)]
pub struct Started {
    child: Child,
    store: Store,
    registration: Registration,
    /// Whether this run owns its launch record, rather than running inside an enclosing run.
    owns: bool,
    speculative: bool,
    slice: Option<Slice>,
    ack: PathBuf,
    began: Instant,
    startup: StartTimers,
    foreground: Option<handoff::Foreground>,
    progress: Option<wait::CommandObserver>,
    /// What the starter could not do and the run goes on without, such as a CPU weight systemd
    /// refused.
    pub warnings: Vec<String>,
}

/// How the command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Exited(ExitStatus),
    /// A cancel ended it; its status, when it had started.
    Cancelled(Option<ExitStatus>),
    /// It could not be started: why.
    NotRun(String),
    /// The floor stopped holding while it ran, so it was ended: why.
    Retired(String),
}

/// A finished command.
#[derive(Debug)]
pub struct Finished {
    pub ended: Ended,
    /// The acknowledged payload's status even when memory evidence overrides its verdict.
    pub payload_status: Option<ExitStatus>,
    pub wall_ms: u64,
    /// From payload authorization to observed exit. Older launchers do not report this.
    pub payload_timing: Option<PayloadTiming>,
    /// What the run's slice measured; `None` without a slice of its own.
    pub measured: Option<Measured>,
    /// Verified kernel high-water mark of the owned slice, including reclaimable cache.
    pub kernel_memory_peak: Option<u64>,
    /// Processes still in the slice after the grace, which were stopped.
    pub left: usize,
    /// What the starter could not do and the run went on without.
    pub warnings: Vec<String>,
    /// A verified owned cap that recorded a new max event and reached its limit on a failed run.
    pub cap_at_peak: Option<u64>,
    /// The retired run recorded a max or OOM event at its own verified hard memory cap.
    pub hard_memory_limit: bool,
    /// Hard-limit events from the verified owned slice and its launcher scope.
    pub memory_max_events: u64,
    /// Sampled tmpfs use of the owned lease, when there was one.
    pub temp: Option<TempUsage>,
    /// The time and last reason for retries before confirmed exec.
    pub handoff_wait: Option<HandoffWait>,
    /// Why `measured` is `None`, when that is known.
    pub unmeasured: Option<String>,
}

impl Finished {
    pub fn memory_censored(&self) -> bool {
        self.hard_memory_limit || self.memory_max_events > 0
    }
}

type LaneGate<'a> =
    dyn FnMut(&Slice, &SliceOwnership, MonotonicDeadline) -> std::io::Result<()> + 'a;

#[derive(Default)]
struct LaunchBinding<'a> {
    job_input: Option<&'a str>,
    lane_gate: Option<&'a mut LaneGate<'a>>,
    interrupt: Option<&'a Interrupt>,
    memory_high: MemoryHigh,
}

fn bind_lane_scope(
    slice: Option<&Slice>,
    owned: &SliceOwnership,
    cutoff: MonotonicDeadline,
    gate: &mut LaneGate<'_>,
) -> std::io::Result<()> {
    let slice =
        slice.ok_or_else(|| std::io::Error::other("lane launch requires an owned slice"))?;
    crate::bounded_io::within_cutoff(Some(cutoff), || {
        let path = slice.dir();
        while !cutoff.expired() {
            if let Ok(owned) = slice.bind_ownership(owned)
                && bound_lane_scope(&path, &owned)?
                && !cutoff.expired()
            {
                gate(slice, &owned, cutoff)?;
                if cutoff.expired() {
                    return Err(rustix::io::Errno::TIMEDOUT.into());
                }
                return Ok(());
            }
            // The manager places the launcher before it waits at the ack gate.
            std::thread::sleep(cutoff.remaining().min(Duration::from_millis(5)));
        }
        Err(rustix::io::Errno::TIMEDOUT.into())
    })
}

fn bound_lane_scope(path: &std::path::Path, owned: &SliceOwnership) -> std::io::Result<bool> {
    use crate::store::Presence;
    match crate::store::owned_presence(path, owned) {
        Presence::Present => Ok(true),
        Presence::Retiring | Presence::Absent => Ok(false),
        Presence::Unknown(reason) => Err(std::io::Error::other(reason)),
    }
}

impl Lease {
    /// Starts `argv` as the run's command. `setup` sets its standard streams and anything else
    /// before it starts. The command gets the lease's variables and its own copy of the lease.
    pub fn launch(
        &mut self,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        self.launch_with_memory_wait(argv, StartWait::No, setup)
    }

    /// Starts an idle-expiring tool beneath a lease with a hard CPU and memory limit.
    pub fn launch_tool(
        &mut self,
        argv: &[OsString],
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        if self.slice.is_none() || self.is_inherited() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "a warm tool requires its own systemd scope",
            )
            .into());
        }
        let width = self.threads();
        self.launch_with_creator(
            argv,
            StartWait::No,
            None,
            setup,
            |slice, ack, bytes, weight| slice.create_tool(ack, bytes, weight, width),
        )
    }

    /// Starts the command while allowing a temporary memory block to clear within `wait`.
    pub fn launch_with_memory_wait(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        self.launch_with_creator(argv, wait, None, setup, Slice::create)
    }

    /// Keep the user's foreground interrupt connected to startup, through the payload gate.
    pub fn launch_observed(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        interrupt: &Interrupt,
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        self.launch_observed_with(argv, wait, interrupt, setup, MemoryHigh::Unlimited)
    }

    /// Start a native gate lane with a high watermark below its verified hard memory limit.
    pub fn launch_gate_observed(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        interrupt: &Interrupt,
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        if !self.has_owned_scope() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "a gate lane requires its own systemd scope",
            )
            .into());
        }
        self.launch_observed_with(argv, wait, interrupt, setup, MemoryHigh::Gate)
    }

    fn launch_observed_with(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        interrupt: &Interrupt,
        setup: impl FnOnce(&mut Command),
        memory_high: MemoryHigh,
    ) -> fastgate_diag::Result<Launch> {
        self.launch_configured(
            argv,
            wait,
            setup,
            |slice, ack, bytes, weight| match memory_high {
                MemoryHigh::Unlimited => slice.create(ack, bytes, weight),
                MemoryHigh::Gate => slice.create_gate(ack, bytes, weight),
            },
            LaunchBinding {
                interrupt: Some(interrupt),
                memory_high,
                ..LaunchBinding::default()
            },
        )
    }

    fn launch_with_creator(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        job_input: Option<&str>,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError>,
    ) -> fastgate_diag::Result<Launch> {
        self.launch_configured(
            argv,
            wait,
            setup,
            create,
            LaunchBinding {
                job_input,
                ..LaunchBinding::default()
            },
        )
    }

    pub(crate) fn launch_lane<'gate>(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
        gate: &'gate mut LaneGate<'gate>,
        job_input: Option<&'gate str>,
    ) -> fastgate_diag::Result<Launch> {
        let wait = match wait {
            StartWait::For(_) | StartWait::Until(_) | StartWait::LiveUntil(_) => wait,
            StartWait::No | StartWait::Unlimited => StartWait::For(handoff::SPAWN_TIMEOUT),
        };
        self.launch_configured(
            argv,
            wait,
            setup,
            Slice::create,
            LaunchBinding {
                lane_gate: Some(gate),
                job_input,
                ..LaunchBinding::default()
            },
        )
    }

    fn launch_configured(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError>,
        binding: LaunchBinding<'_>,
    ) -> fastgate_diag::Result<Launch> {
        if binding.interrupt.is_some_and(Interrupt::requested) {
            return Ok(Launch::Cancelled);
        }
        let wait = wait.begin()?;
        if wait.live_cutoff().is_some() && !self.has_owned_scope() {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "a live deadline requires an owned systemd scope",
            )
            .into());
        }
        let wait = if binding.lane_gate.is_some() {
            wait.for_lane()?
        } else {
            wait
        };
        crate::bounded_io::within_cutoff(wait.cutoff(), || {
            self.launch_in_window(argv, wait, setup, create, binding)
        })
    }

    fn launch_in_window(
        &mut self,
        argv: &[OsString],
        wait: StartWindow,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError>,
        binding: LaunchBinding<'_>,
    ) -> fastgate_diag::Result<Launch> {
        let LaunchBinding {
            job_input,
            lane_gate,
            interrupt,
            memory_high,
        } = binding;
        let interrupted = || interrupt.is_some_and(Interrupt::requested);
        let registration = self.record().ticket.registration();
        let (store, owns) = (self.store.clone(), !self.is_inherited());
        let slice = self.slice.clone();
        let lane = wait
            .lane_cutoff()
            .map(|cutoff| -> fastgate_diag::Result<_> {
                let slice = slice.as_ref().filter(|_| owns).ok_or_else(|| {
                    Box::new(Diagnostic::error(
                        &code::COMMAND_NOT_RUN,
                        "lane launch requires an owned slice and registration",
                    ))
                })?;
                Ok((slice, cutoff))
            })
            .transpose()?;
        let deadline = wait.deadline()?;
        let (cap, ack) = match lane {
            Some((_, cutoff)) => (
                Some(lane_start::cap(self, cutoff)?),
                ack::reserve_lane_ack(&store, &registration, cutoff)?,
            ),
            None => (
                slice.as_ref().map(|_| self.slice_cap()).transpose()?,
                reserve_ack(&store, &registration)?,
            ),
        };
        let ack_name = ack_name(&ack);
        let update = || {
            lane.map(|(slice, cutoff)| lane_start::Update {
                store: &store,
                registration: &registration,
                ack: ack_name,
                slice,
                cutoff,
                job_input,
            })
        };
        let marked = match update() {
            Some(update) => update.apply(lane_start::Phase::Mark),
            None => {
                self.mark_launching(slice.as_ref(), &registration, ack_name, deadline, job_input)
            }
        };
        if !matches!(marked, Ok(true)) {
            // A bounded write may still hold the lane record. Leave its unapproved ACK for reaping.
            if lane.is_none() {
                let _ = std::fs::remove_file(&ack);
            }
            wait.check_lane_cutoff()?;
            check_time(deadline, None)?;
            marked?;
            return Ok(Launch::Cancelled);
        }
        wait.check_lane_cutoff()?;
        check_time(deadline, None)?;
        if interrupted() {
            return self.cancel_unstarted(&registration, &ack, deadline, None);
        }
        let slice_ownership = match slice.as_ref().zip(cap) {
            Some((slice, cap)) => {
                let Some(owned) =
                    self.submit_slice(slice, &registration, ack_name, deadline, update(), || {
                        create(
                            slice,
                            ack_name,
                            cap,
                            scope::weight(self.record().ticket.who.class),
                        )
                    })?
                else {
                    return self.cancel_unstarted(&registration, &ack, deadline, None);
                };
                owned
            }
            None => SliceOwnership::Unverified,
        };
        wait.check_lane_cutoff()?;
        let confirmed = match (update(), &slice) {
            (Some(update), _) => {
                update.apply(lane_start::Phase::Confirm(slice_ownership.clone()))?
            }
            (None, Some(slice)) => {
                self.confirm_slice(slice, &registration, ack_name, &slice_ownership, deadline)?
            }
            (None, None) => true,
        };
        if !confirmed {
            return self.cancel_unstarted(
                &registration,
                &ack,
                deadline,
                slice.as_ref().map(|slice| (slice, &slice_ownership)),
            );
        }
        let foreground = interrupt
            .map(|interrupt| handoff::Foreground::listen(&ack, interrupt.asked.clone()))
            .transpose()
            .map_err(|e| crate::store::io(&ack, "connected to the foreground", &e))?;
        let startup = StartTimers::begin(wait);
        let mut cmd = self.command(
            slice.as_ref(),
            cap,
            &ack,
            argv,
            (startup, memory_high),
            foreground.as_ref(),
        )?;
        setup(&mut cmd);
        let Some(child) = self.start_launcher(
            cmd,
            &ack,
            startup,
            interrupt,
            (slice.as_ref(), &slice_ownership, lane_gate),
        )?
        else {
            return self.cancel_unstarted(
                &registration,
                &ack,
                deadline,
                slice.as_ref().map(|slice| (slice, &slice_ownership)),
            );
        };
        Ok(Launch::Started(Box::new(Started {
            child,
            store,
            registration,
            owns,
            speculative: self.is_speculative(),
            slice,
            ack,
            began: Instant::now(),
            startup,
            foreground,
            progress: None,
            warnings: Vec::new(),
        })))
    }

    fn submit_slice(
        &self,
        slice: &Slice,
        registration: &Registration,
        ack: &str,
        deadline: Option<Instant>,
        lane: Option<lane_start::Update<'_>>,
        create: impl FnOnce() -> Result<SliceOwnership, RunError>,
    ) -> fastgate_diag::Result<Option<SliceOwnership>> {
        let held = self.file.as_ref().ok_or_else(|| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "only a lease owner can create its slice",
            )
        })?;
        let submitting = SliceOwnership::submitting(ack);
        if let Some(lane) = lane {
            if !lane.apply(lane_start::Phase::Monitor(submitting))? {
                return Ok(None);
            }
        } else {
            let a = self.store.admission_for_start(deadline)?;
            check_time(deadline, None)?;
            if self.store.cancelled(registration)? {
                return Ok(None);
            }
            self.store
                .claim_monitor(&a, registration, ack, slice, submitting)?;
        }
        match create() {
            Ok(owned) => Ok(Some(owned)),
            Err(fault) => {
                if matches!(fault, RunError::NotSpawned(_) | RunError::Refused(_)) {
                    if let Some(lane) = lane {
                        lane.apply(lane_start::Phase::Monitor(SliceOwnership::claim(ack)))?;
                    } else {
                        self.store
                            .record_unsubmitted(held, registration, ack, slice)?;
                    }
                }
                check_time(deadline, None)?;
                Err(Diagnostic::error(
                    &code::COMMAND_NOT_RUN,
                    format!(
                        "systemd could not create a new owned slice {}: {}",
                        slice.name,
                        fault.into_io()
                    ),
                )
                .into())
            }
        }
    }

    fn start_launcher(
        &self,
        cmd: Command,
        ack: &Path,
        startup: StartTimers,
        interrupt: Option<&Interrupt>,
        lane: (Option<&Slice>, &SliceOwnership, Option<&mut LaneGate<'_>>),
    ) -> fastgate_diag::Result<Option<Child>> {
        let interrupted = || interrupt.is_some_and(Interrupt::requested);
        if interrupted() {
            return Ok(None);
        }
        let deadline = Some(startup.opening_deadline()?);
        let wait = startup.memory;
        check_time(deadline, None)?;
        wait.check_lane_cutoff()?;
        let program = cmd.get_program().to_owned();
        let flag = interrupt.map(|interrupt| interrupt.asked.clone());
        let child = match handoff::spawn_if(cmd, deadline, move || {
            flag.is_none_or(|flag| !flag.load(std::sync::atomic::Ordering::Relaxed))
        }) {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted && interrupted() => {
                return Ok(None);
            }
            Err(e) => return Err(not_started(&program, &e)),
        };
        let (slice, owned, gate) = lane;
        if let Some(gate) = gate
            && let Err(error) = wait
                .lane_cutoff()
                .ok_or_else(|| std::io::Error::other("lane startup has no deadline"))
                .and_then(|cutoff| bind_lane_scope(slice, owned, cutoff, gate))
        {
            fastgate_process::client::stop(child);
            return Err(not_started(&program, &error));
        }
        let flag = interrupt.map(|interrupt| interrupt.asked.clone());
        match crate::bounded_io::within_cutoff(Some(startup.opening), || {
            AckFile::authorize_if(
                ack,
                self.record().ticket.seq,
                wait.lane_cutoff(),
                move || flag.is_none_or(|flag| !flag.load(std::sync::atomic::Ordering::Relaxed)),
            )
        }) {
            Ok(true) => Ok(Some(child)),
            Ok(false) => {
                handoff::retire_unsubmitted(child, deadline)
                    .map_err(|e| crate::store::io(ack, "cancelled before authorization", &e))?;
                Ok(None)
            }
            Err(e) => {
                fastgate_process::client::stop(child);
                Err(crate::store::io(ack, "authorized", &e))
            }
        }
    }

    fn cancel_unstarted(
        &self,
        registration: &Registration,
        ack: &Path,
        deadline: Option<Instant>,
        submitted: Option<(&Slice, &SliceOwnership)>,
    ) -> fastgate_diag::Result<Launch> {
        if !self.is_inherited() {
            crate::bounded_io::within(deadline, || {
                if let Some((slice, ownership)) = submitted {
                    self.retire_unstarted_slice(
                        slice,
                        registration,
                        ack_name(ack),
                        ownership,
                        |slice, owner| slice.stop_owned(owner, false),
                    )?;
                }
                let a = self.store.admission()?;
                self.store
                    .finish_unstarted(&a, registration, ack_name(ack))?;
                Ok::<(), Box<Diagnostic>>(())
            })?;
        }
        let _ = std::fs::remove_file(ack);
        Ok(Launch::Cancelled)
    }

    fn retire_unstarted_slice(
        &self,
        slice: &Slice,
        registration: &Registration,
        ack: &str,
        ownership: &SliceOwnership,
        stop: impl FnOnce(&Slice, &SliceOwnership) -> Result<(), RetirementError>,
    ) -> fastgate_diag::Result<()> {
        // Keep the bound inode in the monitor claim until retirement. Canonical ownership
        // implies an attached tree and allows cleanup to discard that sidecar.
        let bound = slice.unstarted_ownership(ownership).map_err(|why| {
            Diagnostic::error(&code::COMMAND_NOT_RUN, why).note("retirement was not proved")
        })?;
        let Some(bound) = bound else {
            return Ok(());
        };
        {
            let a = self.store.admission()?;
            let record = self.store.registered_launch(registration)?;
            if !record.awaiting_attachment()
                || record.registered != Some(registration.seq)
                || record.ack.as_deref() != Some(ack)
                || record.supervisor.is_some()
                || record.group.is_some()
            {
                return Err(launched_already(&registration.run, record.stage));
            }
            self.store
                .claim_monitor(&a, registration, ack, slice, bound.clone())?;
        }
        if let Err(error) = stop(slice, &bound) {
            return Err(Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("retirement was not proved for the unstarted run's slice at {error}"),
            )
            .into());
        }
        Ok(())
    }

    /// The command that starts the launcher, with the lease's variables.
    fn command(
        &self,
        slice: Option<&Slice>,
        cap: Option<u64>,
        ack: &Path,
        argv: &[OsString],
        (startup, memory_high): (StartTimers, MemoryHigh),
        foreground: Option<&handoff::Foreground>,
    ) -> fastgate_diag::Result<Command> {
        let cancel = std::path::absolute(self.store.cancel_path(self.run()))
            .map_err(|e| crate::store::io(self.store.root(), "resolved", &e))?;
        let owns = !self.is_inherited();
        let watch = self.watch.as_ref().filter(|_| owns);
        let dir = slice.map(Slice::dir);
        let mut tail = launcher::args(
            ack,
            &cancel,
            watch,
            dir.as_deref(),
            owns,
            self.record().ticket.registration(),
            startup,
        );
        if memory_high == MemoryHigh::Gate {
            tail.insert(0, launcher::GATE_MEMORY_HIGH.into());
        }
        if let Some(foreground) = foreground {
            tail.splice(
                ..0,
                [handoff::FOREGROUND.into(), foreground.name.clone().into()],
            );
        }
        let launcher = launcher_argv(self.launcher.as_deref(), tail, argv)?;
        let mut cmd = match slice {
            Some(s) => s.command_owned(&launcher, cap, ack_name(ack)),
            None => plain(&launcher, owns),
        };
        cmd.envs(self.env());
        Ok(cmd)
    }

    /// Cap the whole run at the amount the queue charged for it.
    fn slice_cap(&self) -> fastgate_diag::Result<u64> {
        crate::machine::cgroup::verify_grant(&self.record().ticket.bounds, self.memory())?;
        Ok(self.memory())
    }

    /// Moves the run to `Launching` under the admission lock, with where its command will run.
    /// `false` when a cancel came first.
    fn mark_launching(
        &self,
        slice: Option<&Slice>,
        registration: &Registration,
        ack: &str,
        deadline: Option<Instant>,
        job_input: Option<&str>,
    ) -> fastgate_diag::Result<bool> {
        let previous = self.store.registered_launch(registration)?;
        if self.is_inherited() {
            let _a = self.store.admission_for_start(deadline)?;
            return Ok(!self.store.cancelled(registration)?);
        }
        if !previous.before_launch() {
            return Err(launched_already(self.run(), previous.stage));
        }
        let end = start_write_deadline(deadline);
        let job = self
            .store
            .stage_job_launch(registration, job_input, ack, end)?;
        let mut record = previous.clone();
        record.stage = Stage::Launching;
        record.ack = Some(ack.to_owned());
        let launch = self.store.stage_launch(self.run(), &record, end)?;
        let a = self.store.admission_for_start(deadline)?;
        check_time(deadline, None)?;
        self.store
            .verify_child_launch(&self.record().ticket, slice)?;
        if self.store.cancelled(registration)? {
            return Ok(false);
        }
        let job = job
            .map(|job| self.store.commit_open_handoff(&a, job))
            .transpose()?;
        let launch = self
            .store
            .commit_launch(&a, registration, &previous, launch)?;
        unlock_start(a, &self.store)?;
        launch.sync()?;
        if let Some(job) = job {
            job.sync()?;
        }
        if let Some(slice) = slice {
            let a = self.store.admission_for_start(deadline)?;
            self.store
                .claim_monitor(&a, registration, ack, slice, SliceOwnership::claim(ack))?;
        }
        Ok(true)
    }

    fn confirm_slice(
        &self,
        slice: &Slice,
        registration: &Registration,
        ack: &str,
        owned: &SliceOwnership,
        deadline: Option<Instant>,
    ) -> fastgate_diag::Result<bool> {
        let previous = self.store.registered_launch(registration)?;
        if previous.stage != Stage::Launching || previous.ack.as_deref() != Some(ack) {
            return Err(launched_already(self.run(), previous.stage));
        }
        let mut record = previous.clone();
        record.slice = Some(slice.name.clone());
        record.slice_dir = Some(slice.dir());
        record.scope = Some(slice.scope.clone());
        record.slice_ownership = owned.clone();
        let launch =
            self.store
                .stage_launch(self.run(), &record, start_write_deadline(deadline))?;
        let a = self.store.admission_for_start(deadline)?;
        check_time(deadline, None)?;
        if self.store.cancelled(registration)? {
            return Ok(false);
        }
        let launch = self
            .store
            .commit_launch(&a, registration, &previous, launch)?;
        self.store
            .claim_monitor(&a, registration, ack, slice, owned.clone())?;
        unlock_start(a, &self.store)?;
        launch.sync()?;
        Ok(true)
    }
}

fn start_write_deadline(deadline: Option<Instant>) -> Instant {
    let bound = crate::store::staged::deadline();
    deadline.map_or(bound, |end| {
        crate::bounded_io::call_deadline().map_or(end, |cap| end.min(cap))
    })
}

fn unlock_start(
    a: crate::store::Admission,
    store: &crate::store::Store,
) -> fastgate_diag::Result<()> {
    a.release()
        .map_err(|e| crate::store::io(store.root(), "unlocked", &e))
}

/// Use a start receipt as an identity only when it belongs to this registration.
pub(crate) fn acknowledged_process(
    store: &Store,
    registration: &Registration,
    name: &str,
) -> Result<Option<(u32, u64)>, String> {
    let prefix = format!("{}+", registration.run);
    if !name.starts_with(&prefix) || ack_name(Path::new(name)) != name {
        return Err("the acknowledgement does not belong to the run".into());
    }
    Ok(
        match read_ack(&store.dir("launch").join(name), registration.seq)? {
            Some(Ack {
                start: Start::Started(pid, started),
                ..
            }) => Some((pid, started)),
            _ => None,
        },
    )
}

pub(crate) fn acknowledged_end(store: &Store, run: &RunId, seq: u64, name: &str) -> bool {
    if !name.starts_with(&format!("{run}+")) || ack_name(Path::new(name)) != name {
        return false;
    }
    read_ack(&store.dir("launch").join(name), seq)
        .is_ok_and(|ack| ack.is_some_and(|a| a.trouble.is_none() && a.end.is_some()))
}

fn ack_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
}

/// The launcher's command line: `launcher`, else this program's `__launch`, then `tail`, the
/// launcher's own arguments, then the command.
fn launcher_argv(
    launcher: Option<&[OsString]>,
    tail: Vec<OsString>,
    argv: &[OsString],
) -> fastgate_diag::Result<Vec<OsString>> {
    let mut out = match launcher {
        Some(l) if !l.is_empty() => l.to_vec(),
        _ => {
            let exe = std::env::current_exe().map_err(|e| {
                let why = format!("fastgate cannot find itself: {e}");
                Diagnostic::error(&code::COMMAND_NOT_RUN, why)
            })?;
            vec![exe.into_os_string(), LAUNCHER.into()]
        }
    };
    let prefix = out.clone();
    out.extend(tail);
    out.push(prefix.len().to_string().into());
    out.extend(prefix);
    out.push("--".into());
    out.extend(argv.iter().cloned());
    Ok(out)
}

/// The launcher run as it is: in a process group of its own for a run of its own, so a cancel can
/// end the command's whole group, and in the enclosing run's group otherwise.
fn plain(launcher: &[OsString], own_group: bool) -> Command {
    let mut cmd = Command::new(&launcher[0]);
    cmd.args(&launcher[1..]);
    if own_group {
        cmd.process_group(0);
    }
    cmd
}

/// A launch asked of a run whose record is not where a launch starts.
fn launched_already(run: &RunId, stage: Stage) -> Box<Diagnostic> {
    let why = match stage {
        Stage::Unknown => "its launch record is missing or from a later version".to_owned(),
        s => format!("its command is already {s:?}").to_lowercase(),
    };
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("run {run} was not launched again: {why}"),
    ))
}

fn not_started(program: &std::ffi::OsStr, e: &std::io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("`{}` could not be started: {e}", program.to_string_lossy()),
    ))
}

#[cfg(test)]
pub(crate) mod tests;

pub(crate) fn output_ram_root() -> std::io::Result<std::path::PathBuf> {
    temp::TempRun::root()
}

pub(crate) fn output_ram_path() -> std::path::PathBuf {
    temp::TempRun::root_path()
}
