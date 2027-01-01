//! Starting a run's command, and waiting for it to end.
//!
//! The command starts through fastgate's own launcher, `fastgate __launch`: in the run's scope
//! when this user has a systemd user manager, else in a process group of its own. The launcher
//! looks for a cancel, starts the command, and stays its parent: it writes an acknowledgement of
//! what came of the start and of how the command ended, and while the run lives it keeps the floor
//! and ends the whole tree on a cancel (and immediately on starter death for foreground runs). So
//! the starter always knows whether the command ran, never starts it a second time, and a detached
//! launch keeps its watch even after its starter exits. Each stage is
//! recorded under the admission lock, so a cancel either finds the command where it runs, or is
//! seen before the command starts.
//!
//! No lease descriptor reaches the command: the starter holds the lease's lock, and once it is
//! gone the run's slice, or the launcher's group, keeps the lease for as long as anything of the
//! run is left.

mod ack;
use crate::machine::handoff;
mod launcher;
mod result;
mod supervise;
pub(crate) use crate::machine::temp;
mod worker;
mod write_cap;
pub use ack::HandoffWait;
pub use temp::{TempUsage, staging_logs, tmpfs_folder};

/// Whether every run that takes a lease of its own gets a `TMPDIR` of its own with it.
pub const OWN_TMPDIR: bool = temp::AVAILABLE;
mod wait;
mod watch;

use ack::{Ack, AckFile, Start, read_ack, reserve_ack};
pub use launcher::launcher;
pub use result::{Ended, Finished, retirement_code};
pub(crate) use watch::{Reading, start_block};
use watch::{StartTimers, StartWindow};
pub use watch::{StartWait, Watch};
pub(crate) use watch::{check_start, check_start_until, check_time};

/// How a retirement for the memory budget begins: the policer killed work over it.
const MEMORY_BUDGET_KILLED: &str = "memory budget exceeded";

/// How a retirement for pressure begins when the run's own limit made it, and not the machine.
pub(crate) const STALLED_AT_LIMIT: &str = "the run stalled at its own memory limit: its";

/// The retirement for a policer's kill: the footprint it sampled and the budget it held.
pub(crate) fn budget_kill((sampled, budget): (u64, u64)) -> String {
    use fastgate_base::format::bytes;
    format!(
        "{MEMORY_BUDGET_KILLED}: fastgate sampled a footprint of {} over the budget of {} and killed the largest target",
        bytes(sampled),
        bytes(budget)
    )
}

use crate::lease::Lease;
use crate::machine::units::systemd::client::RunError;
use crate::machine::units::systemd::scope::RetirementError;
use crate::scope::{self, MemoryHigh, Slice, SliceOwnership};
use crate::store::{LaunchMove, Stage, Store};
use fastgate_base::RunId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_exec::process::placing::placing;
use fastgate_schedule::model::Registration;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Why a fallback run is unmeasured and what its process group cannot retain on launcher loss.
pub const FALLBACK_WARNING: &str = "process-group containment is in use without systemd. A detached process can outlive a killed launcher";

/// The CPU class a run's slice is weighted for.
pub(crate) fn cpu_class(
    class: fastgate_schedule::model::Class,
    low: bool,
) -> fastgate_exec::isolation::types::CpuClass {
    use fastgate_exec::isolation::types::CpuClass;
    use fastgate_schedule::model::Class;
    match (class, low) {
        (Class::Edit, false) => CpuClass::Edit,
        (Class::Suite, false) => CpuClass::Suite,
        (Class::Edit, true) => CpuClass::LowEdit,
        (Class::Suite, true) => CpuClass::LowSuite,
    }
}

/// A caller that needs to wait for its command to retire after interruption.
pub struct Interrupt {
    asked: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether Ctrl-C was pressed since this was last read.
    pressed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    signals: Vec<crate::machine::interrupt::Caught>,
}

impl Interrupt {
    pub fn catch() -> std::io::Result<Self> {
        let mut flag = Self::manual();
        crate::machine::interrupt::on_stop(&flag.asked, &mut flag.signals)?;
        crate::machine::interrupt::on_press(&flag.pressed, &mut flag.signals)?;
        Ok(flag)
    }

    /// Receive a request to settle the coordinator's own partial results. Ordinary signals
    /// remain connected to the process tree's emergency retirement watcher.
    pub fn catch_coordinator() -> std::io::Result<Self> {
        let mut flag = Self::catch()?;
        crate::machine::interrupt::on_user_signal(&flag.asked, &mut flag.signals)?;
        Ok(flag)
    }

    /// Create a request scoped to one operation without changing signal dispositions.
    pub fn manual() -> Self {
        Self {
            asked: Default::default(),
            pressed: Default::default(),
            signals: Vec::new(),
        }
    }

    pub fn requested(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Set once the stop is asked for, for a view that outlives the wait.
    pub fn flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.asked.clone()
    }

    /// Whether Ctrl-C was pressed again. `since` is when the caller first saw the request to stop.
    /// No other signal counts, because a terminal that closes sends more than one.
    fn pressed_again(&self, since: Instant) -> bool {
        self.pressed
            .swap(false, std::sync::atomic::Ordering::Relaxed)
            && since.elapsed() >= ONE_PRESS
    }
}

/// How long one Ctrl-C may go on arriving. A script runner passes it on to a command that got it from
/// the terminal too.
const ONE_PRESS: Duration = Duration::from_millis(500);

impl Drop for Interrupt {
    fn drop(&mut self) {
        for id in self.signals.drain(..) {
            crate::machine::interrupt::release(id);
        }
    }
}

/// The hidden command that starts a run's command.
pub const LAUNCHER: &str = "__launch";

/// How often a running command's memory is sampled.
const POLL: Duration = Duration::from_millis(100);

/// How long the run's slice may keep processes after its command exits, for a program that
/// finishes writing in the background, before they are asked to end; and half of how long they may
/// still show after a kill.
pub const GRACE: Duration = Duration::from_secs(3);

/// What a command that runs to its end is to its run.
#[derive(Clone, Copy)]
pub enum Role {
    QueueExec,
    Command,
    /// A native gate's worker: holds a soft line below its hard limit when the host has an owned
    /// scope, or a policed hard memory budget of its own where the backend declares one.
    Gate,
    /// A verified coordinator, which an interrupt lets stop its workers and write a partial
    /// receipt. The queue still stops the entire tree if that does not complete within the time that
    /// a coordinator has for it.
    Coordinator,
    /// A command that is stopped once it wrote more than this many bytes. It needs a new lease.
    WriteCapped(u64),
}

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
    slice: Option<Slice>,
    ack: PathBuf,
    began: Instant,
    startup: StartTimers,
    foreground: Option<handoff::Foreground>,
    owner_hold: Option<handoff::OwnerHold>,
    progress: Option<wait::CommandObserver>,
    /// The launcher's scope, pinned once it was proved to hold the launcher, so its kills and
    /// systemd-oomd marks can still be read once the launcher is lost and the scope collected.
    launcher_scope: Option<crate::machine::units::Pin>,
    disks: crate::disk::Watched,
}

#[derive(Default)]
struct LaunchBinding<'a> {
    interrupt: Option<&'a Interrupt>,
    memory_high: MemoryHigh,
    write_cap: Option<u64>,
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

    /// Starts the command while allowing a temporary memory block to clear within `wait`.
    pub fn launch_with_memory_wait(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
    ) -> fastgate_diag::Result<Launch> {
        let create = slice_creator(MemoryHigh::Unlimited);
        self.launch_configured(argv, wait, setup, create, LaunchBinding::default())
    }

    /// Starts `argv` as `launch` does and waits for its end, with the user's foreground interrupt
    /// connected from the payload gate to the retirement of the tree. `begun` sees the started
    /// command and returns the observer of its slice. `None` when a cancel came before the start.
    pub fn run_to_end<O: FnMut(&Path)>(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        (role, interrupt): (Role, &Interrupt),
        setup: impl FnOnce(&mut Command),
        begun: impl FnOnce(&mut Started) -> O,
    ) -> fastgate_diag::Result<Option<Finished>> {
        self.run_to_end_watching(argv, wait, (role, interrupt), setup, begun, |_, wait| {
            wait()
        })
    }

    /// Run the coordinator's watcher only while its payload has a live grant.
    pub fn run_to_end_watching<O: FnMut(&Path)>(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        (role, interrupt): (Role, &Interrupt),
        setup: impl FnOnce(&mut Command),
        begun: impl FnOnce(&mut Started) -> O,
        during: impl FnOnce(
            &Lease,
            Box<dyn FnOnce() -> fastgate_diag::Result<Finished> + '_>,
        ) -> fastgate_diag::Result<Finished>,
    ) -> fastgate_diag::Result<Option<Finished>> {
        self.run_to_end_with(
            argv,
            wait,
            (role, interrupt),
            || fastgate_exec::isolation::host::declared(false),
            setup,
            (begun, during),
        )
    }

    fn run_to_end_with<O: FnMut(&Path)>(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        (role, interrupt): (Role, &Interrupt),
        declared: impl FnOnce() -> fastgate_exec::capabilities::Declared,
        setup: impl FnOnce(&mut Command),
        (begun, during): (
            impl FnOnce(&mut Started) -> O,
            impl FnOnce(
                &Lease,
                Box<dyn FnOnce() -> fastgate_diag::Result<Finished> + '_>,
            ) -> fastgate_diag::Result<Finished>,
        ),
    ) -> fastgate_diag::Result<Option<Finished>> {
        let refused = |why: &str| Diagnostic::error(&code::COMMAND_NOT_RUN, why).boxed();
        let mut binding = LaunchBinding {
            interrupt: Some(interrupt),
            ..LaunchBinding::default()
        };
        match role {
            Role::QueueExec | Role::Command | Role::Coordinator => {}
            Role::Gate if self.has_owned_scope() => binding.memory_high = MemoryHigh::Gate,
            Role::Gate => {
                binding.memory_high =
                    gate_memory_high(!self.is_inherited(), false, &declared()).map_err(refused)?;
            }
            Role::WriteCapped(_) if self.is_inherited() => {
                return Err(refused("a write cap requires a new run lease"));
            }
            Role::WriteCapped(bytes) => binding.write_cap = Some(bytes),
        }
        let create = slice_creator(binding.memory_high);
        let mut result = match self.launch_configured(argv, wait, setup, create, binding) {
            Err(fault) => Err(fault),
            Ok(Launch::Cancelled) => Ok(None),
            Ok(Launch::Started(mut started)) => {
                let observe = begun(&mut started);
                during(
                    self,
                    Box::new(|| {
                        self.wait_observed(
                            *started,
                            interrupt,
                            observe,
                            matches!(role, Role::Coordinator),
                        )
                    }),
                )
                .map(Some)
            }
        };
        self.explain_memory(&mut result, matches!(role, Role::QueueExec));
        result
    }

    fn wait_observed(
        &self,
        started: Started,
        interrupt: &Interrupt,
        mut observe: impl FnMut(&Path),
        coordinated: bool,
    ) -> fastgate_diag::Result<Finished> {
        let ticket = &self.record().ticket;
        if !started.owns || ticket.ask.services.is_empty() {
            return started.wait_with(interrupt, observe, coordinated);
        }
        let mut peaks = crate::store::meter::Peaks::new(ticket);
        let result = started.wait_with(
            interrupt,
            |dir| {
                observe(dir);
                peaks.sample(self.store());
            },
            coordinated,
        );
        peaks.settle(self.store(), ticket);
        result
    }

    fn explain_memory(&self, result: &mut fastgate_diag::Result<Option<Finished>>, exec: bool) {
        let memory = |why: &str| why.contains("OOM") || why.contains("memory");
        let why = match result {
            Ok(Some(finished)) => match &mut finished.ended {
                Ended::Retired(why) if !why.starts_with(write_cap::EXCEEDED) => why,
                Ended::NotRun(why) if memory(why) => why,
                _ => return,
            },
            Err(fault) if fault.code.id == code::COMMAND_NOT_RUN.id && memory(&fault.cause) => {
                &mut fault.cause
            }
            _ => return,
        };
        let mut names: Vec<_> = self
            .record()
            .ticket
            .ask
            .services
            .values()
            .map(|s| s.name.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        describe_memory(
            why,
            self.most_memory(),
            self.external_memory(),
            &names,
            exec,
        );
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
        fastgate_base::bounded_io::within_cutoff(wait.cutoff(), || {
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
            interrupt,
            memory_high,
            write_cap,
        } = binding;
        let interrupted = || interrupt.is_some_and(Interrupt::requested);
        let registration = self.record().ticket.registration();
        let _scope_start = fastgate_base::trace::span("scope_start");
        let (store, owns) = (self.store.clone(), !self.is_inherited());
        let slice = self.slice.clone();
        let deadline = wait.deadline()?;
        let cap = slice.as_ref().map(|_| self.slice_cap()).transpose()?;
        let ack = reserve_ack(&store, &registration)?;
        let ack_name = ack_name(&ack);
        let marked = self.mark_launching(slice.as_ref(), &registration, ack_name, deadline);
        if !matches!(marked, Ok(true)) {
            let _ = std::fs::remove_file(&ack);
            check_time(deadline, None)?;
            marked?;
            return Ok(Launch::Cancelled);
        }
        check_time(deadline, None)?;
        if interrupted() {
            return self.cancel_unstarted(&registration, &ack, deadline, None);
        }
        let slice_ownership = match slice.as_ref().zip(cap) {
            Some((slice, cap)) => {
                let Some(owned) =
                    self.submit_slice(slice, &registration, ack_name, deadline, || {
                        // The command's limit can be an hour, which no silent systemd may hold.
                        let end = Instant::now() + watch::opening_timeout();
                        let weight = scope::weight(self.cpu_class());
                        placing(|most| {
                            fastgate_base::bounded_io::within(Some(most.min(end)), || {
                                create(slice, ack_name, cap, weight)
                            })
                        })
                    })?
                else {
                    return self.cancel_unstarted(&registration, &ack, deadline, None);
                };
                owned
            }
            None => SliceOwnership::Unverified,
        };
        let confirmed = match &slice {
            Some(slice) => {
                self.confirm_slice(slice, &registration, ack_name, &slice_ownership, deadline)?
            }
            None => true,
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
            (startup, memory_high, write_cap),
            foreground.as_ref(),
        )?;
        setup(&mut cmd);
        let Some(child) = self.start_launcher(cmd, &ack, startup, interrupt)? else {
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
            slice,
            ack,
            began: Instant::now(),
            startup,
            foreground,
            owner_hold: None,
            progress: None,
            launcher_scope: None,
            disks: Default::default(),
        })))
    }

    fn submit_slice(
        &self,
        slice: &Slice,
        registration: &Registration,
        ack: &str,
        deadline: Option<Instant>,
        create: impl FnOnce() -> Result<SliceOwnership, RunError>,
    ) -> fastgate_diag::Result<Option<SliceOwnership>> {
        let held = self.file.as_ref().ok_or_else(|| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                "only a lease owner can create its slice",
            )
        })?;
        let submitting = SliceOwnership::submitting(ack);
        {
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
                    self.store
                        .record_unsubmitted(held, registration, ack, slice)?;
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
    ) -> fastgate_diag::Result<Option<Child>> {
        let interrupted = || interrupt.is_some_and(Interrupt::requested);
        if interrupted() {
            return Ok(None);
        }
        let deadline = Some(startup.opening_deadline()?);
        check_time(deadline, None)?;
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
        let flag = interrupt.map(|interrupt| interrupt.asked.clone());
        match fastgate_base::bounded_io::within_cutoff(Some(startup.opening), || {
            AckFile::authorize_if(ack, self.record().ticket.seq, None, move || {
                flag.is_none_or(|flag| !flag.load(std::sync::atomic::Ordering::Relaxed))
            })
        }) {
            Ok(true) => Ok(Some(child)),
            Ok(false) => {
                handoff::retire_unsubmitted(child, deadline)
                    .map_err(|e| crate::store::io(ack, "cancelled before authorization", &e))?;
                Ok(None)
            }
            Err(e) => {
                crate::machine::units::systemd::client::stop(child);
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
            fastgate_base::bounded_io::within(deadline, || {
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
        (startup, memory_high, write_cap): (StartTimers, MemoryHigh, Option<u64>),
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
        if self.low && owns {
            tail.insert(0, launcher::LOW.into());
        }
        if let Some(bytes) = write_cap {
            tail.splice(..0, [launcher::WRITE_CAP.into(), bytes.to_string().into()]);
        }
        if let Some(bytes) = cap {
            tail.splice(
                ..0,
                [launcher::SCOPE_MEMORY.into(), bytes.to_string().into()],
            );
        }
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
        // A launcher with a slice of its own leads its own process group too, so a SIGKILL of the
        // caller's group cannot end it before it retires the run's units.
        let mut cmd = plain(&launcher, owns || slice.is_some());
        if slice.is_some() {
            for name in fastgate_base::env::LAUNCHER_STRIPPED_NAMES {
                cmd.env_remove(name);
            }
        }
        cmd.envs(self.env());
        Ok(cmd)
    }

    /// Check the whole grant against the enclosing bounds, then cap the runner's own slice.
    fn slice_cap(&self) -> fastgate_diag::Result<u64> {
        crate::machine::cgroup::verify_grant(&self.record().ticket.bounds, self.memory())?;
        Ok(self.runner_memory())
    }

    /// Moves the run to `Launching` under the admission lock, with where its command will run.
    /// `false` when a cancel came first.
    fn mark_launching(
        &self,
        slice: Option<&Slice>,
        registration: &Registration,
        ack: &str,
        deadline: Option<Instant>,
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
        let mut record = previous.clone();
        self.require_reservation()?;
        record.external_memory = std::num::NonZeroU64::new(self.external_memory());
        record
            .advance(LaunchMove::MarkLaunching {
                ack: ack.to_owned(),
            })
            .map_err(crate::store::illegal)?;
        let launch = self.store.stage_launch(self.run(), &record, end)?;
        let a = self.store.admission_for_start(deadline)?;
        check_time(deadline, None)?;
        self.store
            .verify_child_launch(&self.record().ticket, slice)?;
        if self.store.cancelled(registration)? {
            return Ok(false);
        }
        let launch = self
            .store
            .commit_launch(&a, registration, &previous, launch)?;
        unlock_start(a, &self.store)?;
        launch.sync()?;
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
        if !crate::store::LaunchPhase::read(&previous).starting()
            || previous.ack.as_deref() != Some(ack)
        {
            return Err(launched_already(self.run(), previous.stage));
        }
        let mut record = previous.clone();
        record
            .advance(LaunchMove::ConfirmUnit {
                slice: slice.name.clone(),
                dir: slice.dir(),
                scope: slice.scope.clone(),
                ownership: owned.clone(),
            })
            .map_err(|_| launched_already(self.run(), previous.stage))?;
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

/// What memory high line a gate command sets for a lease on a host declaring `declared`.
/// A backend with a soft line needs an owned scope; one without a soft line runs the gate under
/// its hard budget when it declares kill evidence, and never asks for a soft line.
fn gate_memory_high(
    owned: bool,
    has_scope: bool,
    declared: &fastgate_exec::capabilities::Declared,
) -> Result<MemoryHigh, &'static str> {
    use fastgate_exec::capabilities::GateMemory;
    if !owned {
        return Err(declared.backend.gate_refusal());
    }
    match declared.gate_memory() {
        GateMemory::SoftAndHard if has_scope => Ok(MemoryHigh::Gate),
        GateMemory::HardOnly => Ok(MemoryHigh::Unlimited),
        GateMemory::SoftAndHard | GateMemory::Unsupported => Err(declared.backend.gate_refusal()),
    }
}

/// What asks systemd for a run's slice.
fn slice_creator(
    memory_high: MemoryHigh,
) -> impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError> {
    move |slice: &Slice, ack: &str, bytes, weight| {
        slice.create_limited(ack, bytes, weight, memory_high)
    }
}

fn start_write_deadline(deadline: Option<Instant>) -> Instant {
    let bound = crate::store::staged::deadline();
    deadline.map_or(bound, |end| {
        fastgate_base::bounded_io::call_deadline().map_or(end, |cap| end.min(cap))
    })
}

fn unlock_start(
    a: crate::store::Admission,
    store: &crate::store::Store,
) -> fastgate_diag::Result<()> {
    a.release()
        .map_err(|e| crate::store::io(store.root(), "unlocked", &e))
}

/// Only this registration's launcher can say whether it is still waiting to start.
fn registered_ack(
    store: &Store,
    registration: &Registration,
    name: &str,
) -> Result<Option<Ack>, String> {
    let prefix = format!("{}+", registration.run);
    if !name.starts_with(&prefix) || ack_name(Path::new(name)) != name {
        return Err("the acknowledgement does not belong to the run".into());
    }
    read_ack(&store.dir("launch").join(name), registration.seq).map_err(|why| why.to_string())
}

pub(crate) fn waiting_to_start(
    store: &Store,
    registration: &Registration,
    name: &str,
) -> Result<bool, String> {
    Ok(registered_ack(store, registration, name)?
        .is_some_and(|ack| ack.start == Start::WaitingForMemory && ack.end.is_none()))
}

/// Use a start receipt as an identity only when it belongs to this registration.
pub(crate) fn acknowledged_process(
    store: &Store,
    registration: &Registration,
    name: &str,
) -> Result<Option<(u32, u64)>, String> {
    Ok(match registered_ack(store, registration, name)? {
        Some(Ack {
            start: Start::Started(pid, started),
            ..
        }) => Some((pid, started)),
        _ => None,
    })
}

pub(crate) fn acknowledged_end(store: &Store, run: &RunId, seq: u64, name: &str) -> bool {
    if !name.starts_with(&format!("{run}+")) || ack_name(Path::new(name)) != name {
        return false;
    }
    read_ack(&store.dir("launch").join(name), seq)
        .is_ok_and(|ack| ack.is_some_and(|a| a.trouble.is_none() && a.end.is_some()))
}

pub(crate) fn ack_name(path: &Path) -> &str {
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
            let exe = fastgate_base::own_program::startable().map_err(|e| {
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
        crate::machine::procs::start_in_own_group(&mut cmd);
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
mod pinned;
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;

fn describe_memory(why: &mut String, runner: u64, services: u64, names: &[&str], exec: bool) {
    use fastgate_base::format::bytes;
    let total = runner.saturating_add(services);
    why.push_str(&format!(
        ". Run limit {}, grant {}",
        bytes(runner),
        bytes(total)
    ));
    if services > 0 {
        why.push_str(&format!(", including {} for services", bytes(services)));
        if !names.is_empty() {
            why.push_str(&format!(" ({})", names.join(", ")));
        }
    }
    if exec {
        why.push_str(". Set the limit with `fastgate queue exec --memory`");
    }
}
