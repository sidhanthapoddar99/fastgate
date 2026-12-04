//! Captures complete native reports privately, within the runner's process supervisor.

use super::{Retire, drain, guard, lock, manager, owned, retire, scope, tree};
use crate::scratch::Scratch;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod budget;
mod case;
mod case_exec;
mod case_group;
mod case_time;
mod facts;
pub use facts::{
    RecordedLaunchFacts, expected_recorded_launch_digest, expected_streaming_launch_digest,
    with_recorded_timer_slack,
};
mod launch;
mod pipe;
pub use budget::{ByteBudget, DiagnosticBudget, MAX_OUTPUT};
pub use case::{CASE_LEASE_ENV, RawOutput, capture_case};
pub use case_exec::{CaseTrace, dispatch_case, has_closed_case_descriptors};
use case_group::recording::RecorderCapture;
pub use case_group::{CaseGroups, PressureWatch, RecorderGroup, RecorderMemory, RecorderUsage};
pub use case_time::CaseDeadline;
use launch::Launch;
pub use launch::{Recorded, Recorder};
pub use pipe::OutputPipes;

/// How long a capture gives the command's descendants to retire after it exits.
pub const GRACE: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Failed {
    Start(String),
    Refused(Box<Diagnostic>),
    Timeout(Duration),
    Incomplete(String),
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// A scratch claim and, when available, a systemd slice shared by this set of captures.
pub struct Session {
    scratch: Scratch,
    slice: Option<scope::RunSlice>,
    recorder_group: Option<RecorderGroup>,
    index: AtomicUsize,
}

enum Placement<'a> {
    Independent,
    Leased(Option<&'a Path>),
    LeaseTree,
}

struct CapturePlace<'a> {
    slice: Option<scope::Slice>,
    producer: Option<RecorderCapture<'a>>,
}

impl CapturePlace<'_> {
    fn kill(&self, pid: i32) {
        if let Some(slice) = &self.slice {
            retire::kill_capture(pid, slice);
        } else if let Some(producer) = &self.producer {
            producer.kill();
            owned::kill_child(pid);
        } else {
            let _ = tree::kill_all();
        }
    }
}

/// The enclosing lease authorizes each producer, including at the payload gate.
pub type WorkCheck<'a> = &'a (
        dyn Fn(
    owned::WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
            + Sync
    );

mod compiler;
use compiler::{Compiler, Staged};
pub use compiler::{CompilerCpu, Producer, Reservation, RetiredProducer};

#[derive(Clone, Copy)]
enum Gate<'a> {
    Standard(Option<WorkCheck<'a>>),
    Compiler(Compiler<'a>),
}

enum CaptureOutput<'a> {
    Bounded(ByteBudget),
    Redirected([Stdio; 2], &'a std::cell::Cell<Option<Duration>>),
}

impl<'a> Gate<'a> {
    fn check(self) -> Option<WorkCheck<'a>> {
        match self {
            Self::Standard(check) => check,
            Self::Compiler(compiler) => Some(compiler.check),
        }
    }

    fn compiler(self) -> Option<Compiler<'a>> {
        match self {
            Self::Standard(_) => None,
            Self::Compiler(compiler) => Some(compiler),
        }
    }
}

type InputWriter = JoinHandle<io::Result<()>>;

static SLICES: Mutex<BTreeMap<String, scope::RunSlice>> = Mutex::new(BTreeMap::new());

impl Session {
    pub fn new() -> Result<Self, Failed> {
        tree::with_parallel_children(|| Self::prepare(Placement::Independent))
            .map_err(Failed::Start)?
    }

    /// Use a verified enclosing lease. A fallback lease keeps each capture in its tree.
    pub fn under(
        parent: Option<&Path>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        Self::registered(Placement::Leased(parent), register)
    }

    /// Serialize captures in this process under an already verified queue lease.
    /// The lease owns the cgroup and its limits. Each capture still retires its descendants.
    pub fn in_lease_tree(
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        Self::registered(Placement::LeaseTree, register)
    }

    /// The startup helper is moved into the optional cgroup before it starts real work.
    pub fn in_recorder(group: &RecorderGroup) -> Result<Self, Failed> {
        let mut session = Self::in_lease_tree(|_| Ok(()))?;
        session.recorder_group = Some(group.clone());
        Ok(session)
    }

    fn registered(
        placement: Placement<'_>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        let session =
            tree::with_parallel_children(|| Self::prepare(placement)).map_err(Failed::Start)??;
        register(session.scratch.path()).map_err(Failed::Start)?;
        Ok(session)
    }

    fn prepare(placement: Placement<'_>) -> Result<Self, Failed> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(start)?
            .as_nanos();
        let id = format!(
            "tool_{}_{nanos:x}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        owned::install().map_err(Failed::Start)?;
        let scratch = Scratch::for_capture(&id).map_err(|d| Failed::Start(d.cause))?;
        let slice = guarded_slice(&id, &scratch, placement)?;
        Ok(Self {
            scratch,
            slice,
            recorder_group: None,
            index: AtomicUsize::new(0),
        })
    }

    /// Isolated commands use only the explicit entries of their prepared environment.
    /// Callers that launch other children concurrently must use [tree::with_parallel_children].
    pub fn run(
        &self,
        command: &Command,
        isolated: bool,
        input: Vec<u8>,
        limit: Duration,
        bytes: usize,
    ) -> Result<Output, Failed> {
        self.run_checked(command, isolated, input, limit, bytes, None)
    }

    pub fn run_checked(
        &self,
        command: &Command,
        isolated: bool,
        input: Vec<u8>,
        limit: Duration,
        bytes: impl Into<ByteBudget>,
        check: Option<WorkCheck<'_>>,
    ) -> Result<Output, Failed> {
        self.run_with_gate(
            command,
            Launch::Inherited { isolated, input },
            limit,
            CaptureOutput::Bounded(bytes.into()),
            Gate::Standard(check),
        )
    }

    /// Run under the same guarded deadline and retirement protocol, with output
    /// going to sinks the caller drains independently. Report the observed time from spawn
    /// to exit even when retirement later fails.
    pub fn run_redirected(
        &self,
        command: &Command,
        limit: Duration,
        streams: [Stdio; 2],
        check: WorkCheck<'_>,
    ) -> (Result<Option<i32>, Failed>, Option<Duration>) {
        let wall = std::cell::Cell::new(None);
        let result = self
            .run_with_gate(
                command,
                Launch::inherited(),
                limit,
                CaptureOutput::Redirected(streams, &wall),
                Gate::Standard(Some(check)),
            )
            .map(|output| output.code);
        (result, wall.into_inner())
    }

    pub fn run_compiler(
        &self,
        command: &Command,
        limit: Duration,
        bytes: ByteBudget,
        check: WorkCheck<'_>,
        cpu: &dyn CompilerCpu,
        checker_arg: usize,
    ) -> Result<Output, Failed> {
        self.run_with_gate(
            command,
            Launch::inherited(),
            limit,
            CaptureOutput::Bounded(bytes),
            Gate::Compiler(Compiler {
                check,
                cpu,
                checker_arg,
            }),
        )
    }

    fn run_with_gate(
        &self,
        command: &Command,
        launch: Launch,
        limit: Duration,
        output: CaptureOutput<'_>,
        gate: Gate<'_>,
    ) -> Result<Output, Failed> {
        launch.admits(&output)?;
        let run = || self.run_owned(command, launch, limit, output, gate);
        if self.slice.is_some() || self.recorder_group.is_some() {
            tree::with_parallel_children(run).map_err(Failed::Start)?
        } else {
            tree::with_exclusive_children(run).map_err(Failed::Start)?
        }
    }

    fn run_owned(
        &self,
        command: &Command,
        launch: Launch,
        limit: Duration,
        output: CaptureOutput<'_>,
        gate: Gate<'_>,
    ) -> Result<Output, Failed> {
        let limits = drain::Limits {
            cap: Some(limit),
            grace: GRACE,
        };
        limits.check().map_err(Failed::Start)?;
        let index = self.index.fetch_add(1, Ordering::Relaxed);
        let place = CapturePlace {
            slice: self.slice.as_ref().map(|scope| scope.target(index)),
            producer: self
                .recorder_group
                .as_ref()
                .map(RecorderGroup::capture_producer)
                .transpose()
                .map_err(start)?,
        };
        let marker = self.scratch.path().join(format!("ready-{index}"));
        let checker_arg = gate.compiler().map(|compiler| compiler.checker_arg);
        let mut command = launch.command(command, place.slice.as_ref(), &marker, checker_arg)?;
        let (bytes, redirected) = match output {
            CaptureOutput::Bounded(bytes) => (bytes, None),
            CaptureOutput::Redirected([out, err], wall) => {
                command.stdout(out).stderr(err);
                (ByteBudget::new(0), Some(wall))
            }
        };
        let started = Instant::now();
        let deadline = started + limit;
        let (mut child, staged, spawned) = self.start(
            &mut command,
            &place,
            gate,
            deadline,
            limit,
            launch.detached(),
        )?;
        let pid = child.id() as i32;
        let retired = || {
            if let (Some(compiler), Some(staged)) = (gate.compiler(), staged) {
                compiler.retired(staged, Instant::now() + GRACE);
            }
        };
        if let Err(timeout) = launch.measure(child.id(), deadline, limit) {
            // Keep the helper gated until its tree has been retired.
            let _input_gate = child.stdin.take();
            let retirement = self.retire(child, place, true);
            let _ = std::fs::remove_file(&marker);
            retirement?;
            retired();
            return Err(timeout);
        }
        let writer = match write_input(&mut child, launch.into_input(), deadline) {
            Ok(writer) => writer,
            Err(why) => {
                self.retire(child, place, true)?;
                retired();
                return Err(incomplete(why));
            }
        };
        let captured = drain::capture(child, &limits, started, bytes, &mut || {
            let observed = scope::workload_observed(pid as u32, &marker);
            place.kill(pid);
            observed
        })
        .map(|mut seen| {
            if let Some(wall) = redirected {
                wall.set(seen.wall.map(|wall| wall.saturating_sub(spawned - started)));
                // The caller owns and settles the output streams.
                seen.captured = [Some(Vec::new()), Some(Vec::new())];
            }
            seen
        });
        self.finish(captured, place, &marker, writer, limit, retired)
    }

    fn start(
        &self,
        command: &mut Command,
        place: &CapturePlace<'_>,
        gate: Gate<'_>,
        deadline: Instant,
        limit: Duration,
        detached: bool,
    ) -> Result<(Child, Option<Staged>, Instant), Failed> {
        let fault = |error: &io::Error| {
            Box::new(Diagnostic::error(
                &codes::run::CANNOT_START,
                format!("could not start the launcher: {error}"),
            ))
        };
        let authorize = |phase, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            if let Some(check) = gate.check() {
                check(phase, Some(deadline), allow)
            } else {
                allow()
            }
        };
        let staged = std::cell::Cell::new(None);
        let spawned = std::cell::Cell::new(Instant::now());
        authorize(owned::WorkPhase::Preflight, &mut || Ok(()))
            .and_then(|()| {
                if let Some(slice) = &place.slice {
                    slice
                        .prepare(Some(deadline))
                        .map_err(|why| fault(&io::Error::other(why)))?;
                }
                owned::launch_gate(
                    || {
                        if Instant::now() >= deadline {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                        spawned.set(Instant::now());
                        command.spawn()
                    },
                    Some(self.scratch.path()),
                    Some(deadline),
                    detached,
                    |pid| {
                        if let Some(producer) = &place.producer {
                            producer.place(pid).map_err(|why| fault(&why))?;
                        }
                        if let Some(compiler) = gate.compiler() {
                            staged.set(Some(compiler.reserve(pid, deadline)?));
                        }
                        Ok(())
                    },
                    |open| match (gate.compiler(), staged.get()) {
                        (Some(compiler), Some(producer)) => {
                            compiler.handoff(producer, deadline, open)
                        }
                        (Some(_), None) => {
                            Err(fault(&io::Error::other("the compiler was not staged")))
                        }
                        (None, _) => authorize(owned::WorkPhase::Handoff, &mut || open(b"start\n")),
                    },
                    fault,
                )
                .map(|child| (child, staged.get(), spawned.get()))
            })
            .map_err(|error| {
                if owned::launches_blocked() {
                    self.scratch.retain_for_recovery();
                    Failed::Start(error.cause)
                } else if Instant::now() >= deadline {
                    Failed::Timeout(limit)
                } else if error.code.id == codes::run::CANNOT_START.id {
                    Failed::Start(error.cause)
                } else {
                    Failed::Refused(error)
                }
            })
    }

    fn finish(
        &self,
        monitored: Result<drain::Drained, drain::MonitorFailed>,
        place: CapturePlace<'_>,
        marker: &Path,
        writer: Option<InputWriter>,
        limit: Duration,
        retired: impl FnOnce(),
    ) -> Result<Output, Failed> {
        let mut seen = match monitored {
            Ok(seen) => seen,
            Err(failure) => {
                self.retire(failure.child, place, true)?;
                retired();
                return Err(Failed::Incomplete(failure.why));
            }
        };
        let Some(child) = seen.child.take() else {
            self.scratch.retain_for_recovery();
            if place.slice.is_none() && place.producer.is_none() {
                // The exit watcher still owns the leader. Kill the tree without reaping
                // that registered PID, and keep later launches away from this handoff.
                owned::block_launches();
                let _ = tree::kill_all();
            }
            return Err(Failed::Incomplete(
                "the child's exit could not be confirmed".into(),
            ));
        };
        let stopped = seen.termination != drain::Termination::Natural || seen.unread.is_some();
        let retire = self.retire(child, place, stopped);
        let ready = std::fs::read(marker);
        let _ = std::fs::remove_file(marker);
        let retire = retire?;
        retired();
        if let Some(why) = seen.unread.or(seen.unseen) {
            return Err(Failed::Incomplete(why));
        }
        complete_within_limit(seen.termination, limit)?;
        if seen.abandoned || retire != Retire::Clean {
            return Err(leftovers());
        }
        if !ready.is_ok_and(|bytes| bytes == b"ready") {
            return Err(Failed::Start("could not start the launcher".into()));
        }
        if let Some(writer) = writer {
            writer
                .join()
                .map_err(|_| Failed::Incomplete("the input writer stopped".into()))?
                .map_err(incomplete)?;
        }
        let [stdout, stderr] = seen.captured;
        Ok(Output {
            code: seen.exit,
            stdout: text(stdout)?,
            stderr: text(stderr)?,
        })
    }

    fn retire(
        &self,
        child: Child,
        place: CapturePlace<'_>,
        stopped: bool,
    ) -> Result<Retire, Failed> {
        let pid = child.id() as i32;
        let grace = if stopped { Duration::ZERO } else { GRACE };
        let (retired, fault) = match (place.slice, place.producer) {
            (_, Some(producer)) => {
                if stopped {
                    producer.kill();
                    owned::kill_child(pid);
                }
                self.reap(child)?;
                match producer.retire(grace) {
                    Ok(retired) => (retired, None),
                    Err(why) => (Retire::Unknown, Some(why.to_string())),
                }
            }
            (Some(slice), None) => {
                if stopped {
                    retire::kill_capture(pid, &slice);
                }
                // The kernel still counts the waitable leader in the scope until it is reaped.
                self.reap(child)?;
                retire::slice(&slice, grace)
            }
            (None, None) if !stopped => {
                self.reap(child)?;
                // A kernel ECHILD proves that the subreaper holds no adopted tree.
                match tree::no_children() {
                    Ok(true) => (Retire::Clean, None),
                    Ok(false) => self.retire_tree(grace, || Ok(())),
                    Err(why) => {
                        let (retired, _) = self.retire_tree(grace, || Ok(()));
                        (retired, Some(why))
                    }
                }
            }
            (None, None) => self.retire_tree(grace, || owned::reap(child)),
        };
        if retired == Retire::Unknown {
            self.scratch.retain_for_recovery();
            return Err(Failed::Incomplete(fault.unwrap_or_else(|| {
                "process retirement could not be confirmed".into()
            })));
        }
        let record = self.scratch.path().join(format!("group-{pid}"));
        std::fs::remove_file(record).map_err(incomplete)?;
        fault.map_or(Ok(retired), |why| Err(Failed::Incomplete(why)))
    }

    fn retire_tree(
        &self,
        grace: Duration,
        reap: impl FnOnce() -> Result<(), String>,
    ) -> (Retire, Option<String>) {
        let mut reap_fault = None;
        let (retired, fault) = retire::tree(grace, || reap_fault = reap().err());
        if retired == Retire::Unknown {
            owned::block_launches();
        }
        (retired, fault.or(reap_fault))
    }

    fn reap(&self, child: Child) -> Result<(), Failed> {
        owned::reap(child).map_err(|why| {
            self.scratch.retain_for_recovery();
            Failed::Incomplete(why)
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(slice) = &self.slice {
            let stopped = tree::with_parallel_children(|| slice.stop().is_ok());
            if stopped == Ok(true) {
                lock(&SLICES).remove(&slice.name);
            } else {
                self.scratch.retain_for_recovery();
            }
        }
    }
}

fn guarded_slice(
    id: &str,
    scratch: &Scratch,
    placement: Placement<'_>,
) -> Result<Option<scope::RunSlice>, Failed> {
    let fallback = || {
        guard::verify_no_swap()
            .map(|_| None)
            .map_err(|d| Failed::Start(d.cause))
    };
    let (parent, manager) = match placement {
        Placement::Independent => match manager::guarded() {
            Ok(manager) => (None, manager),
            Err(_) => return fallback(),
        },
        Placement::Leased(Some(parent)) => {
            (Some(parent), manager::guarded().map_err(Failed::Start)?)
        }
        Placement::Leased(None) | Placement::LeaseTree => return fallback(),
    };
    owned::launching(|| open_slice(id, scratch, parent, manager)).map(Some)
}

fn open_slice(
    id: &str,
    scratch: &Scratch,
    parent: Option<&Path>,
    manager: manager::GuardedManager,
) -> Result<scope::RunSlice, Failed> {
    let slice = scope::RunSlice::start_guarded(id, parent, manager, |claim| {
        scratch.record_slice(claim).map_err(|d| d.cause)
    })
    .map_err(|failure| match failure {
        scope::StartFailure::Unsubmitted(why) | scope::StartFailure::Retired(why) => {
            Failed::Start(why)
        }
        scope::StartFailure::Uncertain(why) => {
            scratch.retain_for_recovery();
            Failed::Start(why)
        }
    })?;
    lock(&SLICES).insert(slice.name.clone(), slice.clone());
    Ok(slice)
}

pub(super) fn stop_scopes() -> bool {
    let slices = std::mem::take(&mut *lock(&SLICES));
    let mut proved = true;
    for slice in slices.into_values() {
        if let Err(why) = slice.stop() {
            eprintln!(
                "fastgate: retirement was not proved for capture slice {}. {why}",
                slice.name
            );
            proved = false;
        }
    }
    proved
}

fn write_input(
    child: &mut Child,
    input: Vec<u8>,
    deadline: Instant,
) -> io::Result<Option<InputWriter>> {
    let mut pipe = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("the input pipe was not created"))?;
    if input.is_empty() {
        return Ok(None);
    }
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    let flags = fcntl_getfl(&pipe)?;
    fcntl_setfl(&pipe, flags | OFlags::NONBLOCK)?;
    std::thread::Builder::new()
        .name("tool stdin".into())
        .spawn(move || {
            let mut rest = input.as_slice();
            while !rest.is_empty() {
                if Instant::now() >= deadline {
                    return Err(io::Error::other("tool input exceeded its deadline"));
                }
                match pipe.write(rest) {
                    Ok(0) => return Err(io::Error::other("the tool input pipe stopped")),
                    Ok(written) => rest = &rest[written..],
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })
        .map(Some)
}

fn text(bytes: Option<Vec<u8>>) -> Result<String, Failed> {
    String::from_utf8(
        bytes.ok_or_else(|| Failed::Incomplete("a tool stream did not reach EOF".into()))?,
    )
    .map_err(|_| Failed::Incomplete("tool output was not UTF-8".into()))
}

fn complete_within_limit(termination: drain::Termination, limit: Duration) -> Result<(), Failed> {
    match termination {
        drain::Termination::StartupCap | drain::Termination::WorkloadCap => {
            Err(Failed::Timeout(limit))
        }
        drain::Termination::PipeGrace => Err(leftovers()),
        drain::Termination::Natural => Ok(()),
    }
}

fn leftovers() -> Failed {
    Failed::Incomplete("a process or its output survived the launcher".into())
}

fn start(error: impl std::fmt::Display) -> Failed {
    Failed::Start(format!("could not start the launcher: {error}"))
}

fn incomplete(error: io::Error) -> Failed {
    Failed::Incomplete(error.to_string())
}

pub use launch::HeldLaunch;

#[cfg(test)]
mod tests;
