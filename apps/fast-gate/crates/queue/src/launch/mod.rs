//! Starting a run's command, and waiting for it to end.
//!
//! The command starts through fast-gate's own launcher, `fast-gate __launch`: in the run's scope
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
pub use temp::TempUsage;
mod wait;
mod watch;

use ack::{Ack, AckFile, Start, read_ack, reserve_ack};
pub use job::RetiredJob;
pub use job_interrupt::InvocationInterrupt;
pub use launcher::launcher;
use watch::StartWindow;
pub(crate) use watch::start_block;
pub use watch::{StartWait, Watch};
pub(crate) use watch::{check_start, check_time};

use crate::bounded_io::MonotonicDeadline;
use crate::history::Measured;
use crate::lease::Lease;
use crate::model::{Registration, RunId};
use crate::scope::{self, Slice, SliceOwnership};
use crate::store::{Stage, Store};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// Why a fallback run is unmeasured and what its process group cannot retain on launcher loss.
pub const FALLBACK_WARNING: &str = "process-group containment is in use without systemd. A detached process can outlive a killed launcher";

/// A caller that needs to wait for its command to retire after a terminal signal.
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
    pub fn catch() -> std::io::Result<Self> {
        let mut flag = Self {
            asked: Default::default(),
            signals: Vec::new(),
        };
        for signal in STOP_SIGNALS {
            let id = signal_hook::flag::register(signal, flag.asked.clone())?;
            flag.signals.push(id);
        }
        Ok(flag)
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
    slice: Option<Slice>,
    ack: PathBuf,
    began: Instant,
    start_window: StartWindow,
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
    pub wall_ms: u64,
    /// What the run's slice measured; `None` without a slice of its own.
    pub measured: Option<Measured>,
    /// Processes still in the slice after the grace, which were stopped.
    pub left: usize,
    /// What the starter could not do and the run went on without.
    pub warnings: Vec<String>,
    /// Sampled tmpfs use of the owned lease, when there was one.
    pub temp: Option<TempUsage>,
    /// Why `measured` is `None`, when that is known.
    pub unmeasured: Option<String>,
}

type LaneGate<'a> =
    dyn FnMut(&Slice, &SliceOwnership, MonotonicDeadline) -> std::io::Result<()> + 'a;

#[derive(Default)]
struct LaunchBinding<'a> {
    job_input: Option<&'a str>,
    lane_gate: Option<&'a mut LaneGate<'a>>,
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
    ) -> fast_gate_diag::Result<Launch> {
        self.launch_with_memory_wait(argv, StartWait::No, setup)
    }

    /// Starts the command while allowing a temporary memory block to clear within `wait`.
    pub fn launch_with_memory_wait(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
    ) -> fast_gate_diag::Result<Launch> {
        self.launch_with_creator(argv, wait, None, setup, Slice::create)
    }

    fn launch_with_creator(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        job_input: Option<&str>,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, String>,
    ) -> fast_gate_diag::Result<Launch> {
        self.launch_with_gate(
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
    ) -> fast_gate_diag::Result<Launch> {
        let wait = match wait {
            StartWait::For(_) | StartWait::Until(_) => wait,
            StartWait::No | StartWait::Unlimited => StartWait::For(handoff::SPAWN_TIMEOUT),
        };
        self.launch_with_gate(
            argv,
            wait,
            setup,
            Slice::create,
            LaunchBinding {
                lane_gate: Some(gate),
                ..LaunchBinding::default()
            },
        )
    }

    fn launch_with_gate(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, String>,
        binding: LaunchBinding<'_>,
    ) -> fast_gate_diag::Result<Launch> {
        let wait = wait.begin()?;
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
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, String>,
        binding: LaunchBinding<'_>,
    ) -> fast_gate_diag::Result<Launch> {
        let LaunchBinding {
            job_input,
            lane_gate,
        } = binding;
        let registration = self.record().ticket.registration();
        let (store, owns) = (self.store.clone(), !self.is_inherited());
        let slice = self.slice.clone();
        let lane = wait
            .lane_cutoff()
            .map(|cutoff| -> fast_gate_diag::Result<_> {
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
            })
        };
        let marked = match update() {
            Some(update) => update.apply(None),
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
        // The claim is recoverable even if the manager commits the create without replying.
        let created =
            slice
                .as_ref()
                .zip(cap)
                .map_or(Ok(SliceOwnership::Unverified), |(slice, cap)| {
                    create(
                        slice,
                        ack_name,
                        cap,
                        scope::weight(self.record().ticket.who.class),
                    )
                    .map_err(|why| Box::new(Diagnostic::error(&code::COMMAND_NOT_RUN, why)))
                });
        wait.check_lane_cutoff()?;
        let slice_ownership = created?;
        let confirmed = match (update(), &slice) {
            (Some(update), _) => update.apply(Some(slice_ownership.clone()))?,
            (None, Some(slice)) => {
                self.confirm_slice(slice, &registration, ack_name, &slice_ownership, deadline)?
            }
            (None, None) => true,
        };
        if !confirmed {
            return Ok(Launch::Cancelled);
        }
        // If the launcher fails to start, the record and monitor claim let a later sweep
        // retire the unattached launch after the starter's lock is gone.
        let (child, warnings) = self.start_launcher(
            (slice.as_ref(), cap, &slice_ownership),
            &ack,
            argv,
            wait,
            setup,
            lane_gate,
        )?;
        Ok(Launch::Started(Box::new(Started {
            child,
            store,
            registration,
            owns,
            slice,
            ack,
            began: Instant::now(),
            start_window: wait,
            warnings,
        })))
    }

    fn start_launcher(
        &self,
        placement: (Option<&Slice>, Option<u64>, &SliceOwnership),
        ack: &Path,
        argv: &[OsString],
        wait: StartWindow,
        setup: impl FnOnce(&mut Command),
        gate: Option<&mut LaneGate<'_>>,
    ) -> fast_gate_diag::Result<(Child, Vec<String>)> {
        let (slice, cap, owned) = placement;
        let deadline = wait.deadline()?;
        check_time(deadline, None)?;
        wait.check_lane_cutoff()?;
        let mut cmd = self.command(slice, cap, ack, argv, wait)?;
        setup(&mut cmd);
        let program = cmd.get_program().to_owned();
        let child = handoff::spawn(cmd, deadline).map_err(|e| not_started(&program, &e))?;
        if let Some(gate) = gate
            && let Err(error) = wait
                .lane_cutoff()
                .ok_or_else(|| std::io::Error::other("lane startup has no deadline"))
                .and_then(|cutoff| bind_lane_scope(slice, owned, cutoff, gate))
        {
            fast_gate_process::client::stop(child);
            return Err(not_started(&program, &error));
        }
        if let Err(e) = AckFile::authorize(ack, self.record().ticket.seq, wait.lane_cutoff()) {
            fast_gate_process::client::stop(child);
            return Err(crate::store::io(ack, "authorized", &e));
        }
        Ok((child, Vec::new()))
    }

    /// The command that starts the launcher, with the lease's variables.
    fn command(
        &self,
        slice: Option<&Slice>,
        cap: Option<u64>,
        ack: &Path,
        argv: &[OsString],
        wait: StartWindow,
    ) -> fast_gate_diag::Result<Command> {
        let cancel = std::path::absolute(self.store.cancel_path(self.run()))
            .map_err(|e| crate::store::io(self.store.root(), "resolved", &e))?;
        let owns = !self.is_inherited();
        let watch = self.watch.as_ref().filter(|_| owns);
        let dir = slice.map(Slice::dir);
        let tail = launcher::args(
            ack,
            &cancel,
            watch,
            dir.as_deref(),
            owns,
            self.record().ticket.seq,
            wait,
        );
        let launcher = launcher_argv(self.launcher.as_deref(), tail, argv)?;
        let mut cmd = match slice {
            Some(s) => s.command_owned(&launcher, cap, ack_name(ack)),
            None => plain(&launcher, owns),
        };
        cmd.envs(self.env());
        Ok(cmd)
    }

    /// Cap the whole run at the amount the queue charged for it.
    fn slice_cap(&self) -> fast_gate_diag::Result<u64> {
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
    ) -> fast_gate_diag::Result<bool> {
        let a = self.store.admission_for_start(deadline)?;
        check_time(deadline, None)?;
        self.store.check_pinned()?;
        let mut record = self.store.registered_launch(registration)?;
        if self.store.cancelled(registration)? {
            return Ok(false);
        }
        if self.is_inherited() {
            return Ok(true);
        }
        if record.stage != Stage::Admitted {
            return Err(launched_already(self.run(), record.stage));
        }
        self.store
            .reserve_job_launch(&a, registration, job_input, ack)?;
        record.stage = Stage::Launching;
        record.ack = Some(ack.to_owned());
        self.store.write_launch(&a, self.run(), &record)?;
        if let Some(slice) = slice {
            self.store
                .claim_monitor(&a, registration, ack, slice, SliceOwnership::claim(ack))?;
        }
        a.release()
            .map_err(|e| crate::store::io(self.store.root(), "unlocked", &e))?;
        Ok(true)
    }

    fn confirm_slice(
        &self,
        slice: &Slice,
        registration: &Registration,
        ack: &str,
        owned: &SliceOwnership,
        deadline: Option<Instant>,
    ) -> fast_gate_diag::Result<bool> {
        let a = self.store.admission_for_start(deadline)?;
        check_time(deadline, None)?;
        let mut record = self.store.registered_launch(registration)?;
        if self.store.cancelled(registration)? {
            return Ok(false);
        }
        if record.stage != Stage::Launching || record.ack.as_deref() != Some(ack) {
            return Err(launched_already(self.run(), record.stage));
        }
        record.slice = Some(slice.name.clone());
        record.slice_dir = Some(slice.dir());
        record.scope = Some(slice.scope.clone());
        record.slice_ownership = owned.clone();
        self.store.write_launch(&a, self.run(), &record)?;
        self.store
            .claim_monitor(&a, registration, ack, slice, owned.clone())?;
        a.release()
            .map_err(|e| crate::store::io(self.store.root(), "unlocked", &e))?;
        Ok(true)
    }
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
) -> fast_gate_diag::Result<Vec<OsString>> {
    let mut out = match launcher {
        Some(l) if !l.is_empty() => l.to_vec(),
        _ => {
            let exe = std::env::current_exe().map_err(|e| {
                let why = format!("fast-gate cannot find itself: {e}");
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
