//! Captures complete native reports privately, within the runner's process supervisor.

use super::{Retire, drain, guard, lock, owned};
use crate::isolation::group::{retire, tree};
use crate::isolation::systemd::cgroup::manager;
use crate::isolation::systemd::retire as slice_retire;
use crate::isolation::systemd::scope;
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
mod launch;
mod pipe;
pub use budget::{ByteBudget, MAX_OUTPUT};
pub use case::{RawOutput, capture_case};
use launch::Launch;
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
    index: AtomicUsize,
}

enum Placement<'a> {
    Independent,
    Leased(Option<&'a Path>),
    LeaseTree,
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

enum CaptureOutput<'a, 'observer> {
    Bounded(ByteBudget),
    Redirected(Redirected<'a, 'observer>),
}

type Observer<'a> = &'a mut dyn FnMut(Option<u32>) -> bool;

struct Redirected<'a, 'observer> {
    streams: [Stdio; 2],
    wall: &'a std::cell::Cell<Option<Duration>>,
    stopped: &'a std::cell::Cell<bool>,
    observe: Option<Observer<'observer>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ObservedExit {
    Exited(Option<i32>),
    Stopped,
}

/// Whether a capture showed its process tree retired before it returned. A capture that fails
/// after the proof, on an unread stream or bytes that are not text, still proved it; one that
/// fails before the proof, or because the proof could not be made, did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retired {
    Proved,
    Unproved,
}

/// What an observed, redirected capture gives: how it ended, the workload's wall time when it
/// started, and whether its tree was shown retired.
#[derive(Debug)]
pub struct ObservedRun {
    pub exit: Result<ObservedExit, Failed>,
    pub wall: Option<Duration>,
    pub retired: Retired,
}

type InputWriter = JoinHandle<io::Result<()>>;

static SLICES: Mutex<BTreeMap<String, scope::RunSlice>> = Mutex::new(BTreeMap::new());

impl Session {
    pub fn new() -> Result<Self, Failed> {
        tree::with_parallel_children(|| Self::prepare(Placement::Independent))
            .map_err(Failed::Start)?
    }

    /// Use a verified enclosing lease's unit. A fallback lease keeps each capture in its tree.
    pub fn under(
        parent: Option<&crate::isolation::Unit>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        Self::registered(
            Placement::Leased(parent.and_then(crate::isolation::Unit::dir)),
            register,
        )
    }

    /// Serialize captures in this process under an already verified queue lease.
    /// The lease owns the cgroup and its limits. Each capture still retires its descendants.
    pub fn in_lease_tree(
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        Self::registered(Placement::LeaseTree, register)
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
            Launch { isolated, input },
            limit,
            CaptureOutput::Bounded(bytes.into()),
            check,
            &std::cell::Cell::new(false),
        )
    }

    /// Observe a verified workload PID, or request retirement before one is available.
    /// The observer must return promptly so the supervisor can enforce its deadlines.
    /// The startup deadline covers authorization. The worker owns its workload deadlines.
    pub fn run_redirected_observed(
        &self,
        command: &Command,
        startup_limit: Duration,
        streams: [Stdio; 2],
        check: WorkCheck<'_>,
        observe: &mut dyn FnMut(Option<u32>) -> bool,
    ) -> ObservedRun {
        let run = self.redirect(command, startup_limit, streams, check, Some(observe));
        #[cfg(feature = "test-isolation")]
        let run = unproved_for_test(command, run);
        run
    }

    fn redirect(
        &self,
        command: &Command,
        limit: Duration,
        streams: [Stdio; 2],
        check: WorkCheck<'_>,
        observe: Option<Observer<'_>>,
    ) -> ObservedRun {
        let wall = std::cell::Cell::new(None);
        let stopped = std::cell::Cell::new(false);
        let proved = std::cell::Cell::new(false);
        let exit = self
            .run_with_gate(
                command,
                Launch::inherited(),
                limit,
                CaptureOutput::Redirected(Redirected {
                    streams,
                    wall: &wall,
                    stopped: &stopped,
                    observe,
                }),
                Some(check),
                &proved,
            )
            .map(|output| {
                if stopped.get() {
                    ObservedExit::Stopped
                } else {
                    ObservedExit::Exited(output.code)
                }
            });
        ObservedRun {
            exit,
            wall: wall.into_inner(),
            retired: if proved.get() {
                Retired::Proved
            } else {
                Retired::Unproved
            },
        }
    }

    fn run_with_gate(
        &self,
        command: &Command,
        launch: Launch,
        limit: Duration,
        output: CaptureOutput<'_, '_>,
        check: Option<WorkCheck<'_>>,
        proved: &std::cell::Cell<bool>,
    ) -> Result<Output, Failed> {
        let run = || self.run_owned(command, launch, limit, output, check, proved);
        if self.slice.is_some() {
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
        output: CaptureOutput<'_, '_>,
        check: Option<WorkCheck<'_>>,
        proved: &std::cell::Cell<bool>,
    ) -> Result<Output, Failed> {
        let index = self.index.fetch_add(1, Ordering::Relaxed);
        let slice = self.slice.as_ref().map(|scope| scope.target(index));
        let marker = self.scratch.path().join(format!("ready-{index}"));
        let mut command = launch.command(command, slice.as_ref(), &marker)?;
        let (bytes, redirect) = match output {
            CaptureOutput::Bounded(bytes) => (bytes, None),
            CaptureOutput::Redirected(Redirected {
                streams: [out, err],
                wall,
                stopped,
                observe,
            }) => {
                command.stdout(out).stderr(err);
                (ByteBudget::new(0), Some((wall, stopped, observe)))
            }
        };
        // Even when the worker owns its execution deadlines, the startup limit must fit.
        let limits = drain::Limits {
            cap: Some(limit),
            grace: GRACE,
        };
        limits.check().map_err(Failed::Start)?;
        let (delivered, observer) = match redirect {
            Some((wall, stopped, observe)) => (Some((wall, stopped)), observe),
            None => (None, None),
        };
        let started = Instant::now();
        let deadline = started + limit;
        let (mut child, spawned) =
            self.start(&mut command, slice.as_ref(), check, deadline, limit)?;
        let pid = child.id() as i32;
        let writer = match write_input(&mut child, launch.into_input(), deadline) {
            Ok(writer) => writer,
            Err(why) => {
                self.retire(child, slice, true, proved)?;
                return Err(incomplete(why));
            }
        };
        let mut poll = observer.map(|observe| {
            let marker = &marker;
            let mut ready = None;
            move || {
                if ready.is_none()
                    && std::fs::read(marker).is_ok_and(|bytes| bytes == b"ready")
                    && scope::workload_observed(pid as u32, marker)
                {
                    ready = Some(pid as u32);
                }
                if observe(ready) {
                    drain::Observation::Stop
                } else if ready.is_some() {
                    drain::Observation::Running
                } else {
                    drain::Observation::Starting
                }
            }
        });
        let mut kill = || {
            let observed = scope::workload_observed(pid as u32, &marker);
            if let Some(slice) = &slice {
                slice_retire::kill_capture(pid, slice);
            } else {
                let _ = tree::kill_all();
            }
            observed
        };
        let observed = poll
            .as_mut()
            .map(|poll| poll as &mut dyn FnMut() -> drain::Observation);
        let captured = drain::capture_observed(child, &limits, started, bytes, &mut kill, observed)
            .map(|mut seen| {
                if let Some((wall, stopped)) = delivered {
                    wall.set(seen.wall.map(|wall| wall.saturating_sub(spawned - started)));
                    stopped.set(seen.termination == drain::Termination::Stopped);
                    // The caller owns and settles the output streams.
                    seen.captured = [Some(Vec::new()), Some(Vec::new())];
                }
                seen
            });
        self.finish(captured, slice, &marker, writer, limit, proved)
    }

    fn start(
        &self,
        command: &mut Command,
        slice: Option<&scope::Slice>,
        check: Option<WorkCheck<'_>>,
        deadline: Instant,
        limit: Duration,
    ) -> Result<(Child, Instant), Failed> {
        let fault = |error: &io::Error| {
            Diagnostic::error(
                &codes::run::CANNOT_START,
                format!("could not start the launcher: {error}"),
            )
            .boxed()
        };
        let authorize = |phase, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
            if let Some(check) = check {
                check(phase, Some(deadline), allow)
            } else {
                allow()
            }
        };
        let spawned = std::cell::Cell::new(Instant::now());
        authorize(owned::WorkPhase::Preflight, &mut || Ok(()))
            .and_then(|()| {
                if let Some(slice) = slice {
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
                    |_| Ok(()),
                    |open| authorize(owned::WorkPhase::Handoff, &mut || open(b"start\n")),
                    fault,
                )
                .map(|child| (child, spawned.get()))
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
        slice: Option<scope::Slice>,
        marker: &Path,
        writer: Option<InputWriter>,
        limit: Duration,
        proved: &std::cell::Cell<bool>,
    ) -> Result<Output, Failed> {
        let mut seen = match monitored {
            Ok(seen) => seen,
            Err(failure) => {
                self.retire(failure.child, slice, true, proved)?;
                return Err(Failed::Incomplete(failure.why));
            }
        };
        let Some(child) = seen.child.take() else {
            self.scratch.retain_for_recovery();
            if slice.is_none() {
                // The exit watcher still owns the leader. Kill the tree without reaping
                // that registered PID, and keep later launches away from this handoff.
                owned::block_launches();
                let _ = tree::kill_all();
            }
            return Err(Failed::Incomplete(
                "the child's exit could not be confirmed".into(),
            ));
        };
        let requested = seen.termination == drain::Termination::Stopped;
        let stopped = seen.termination != drain::Termination::Natural || seen.unread.is_some();
        let retire = self.retire(child, slice, stopped, proved);
        let ready = std::fs::read(marker);
        let _ = std::fs::remove_file(marker);
        let retire = retire?;
        if let Some(why) = seen.unread.or(seen.unseen) {
            return Err(Failed::Incomplete(why));
        }
        verify_completion(seen.termination, limit, retire, seen.abandoned)?;
        if requested {
            return Ok(Output::default());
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

    /// Retires the capture's tree, and sets `proved` once it is shown retired, whatever fault
    /// follows.
    fn retire(
        &self,
        child: Child,
        slice: Option<scope::Slice>,
        stopped: bool,
        proved: &std::cell::Cell<bool>,
    ) -> Result<Retire, Failed> {
        let pid = child.id() as i32;
        settle(&self.scratch, pid, proved, || {
            self.retire_unit(child, slice, stopped)
        })
    }

    /// Ends the capture's tree and reads whether it is gone, with the fault seen on the way.
    fn retire_unit(
        &self,
        child: Child,
        slice: Option<scope::Slice>,
        stopped: bool,
    ) -> Result<(Retire, Option<String>), Failed> {
        let pid = child.id() as i32;
        let grace = if stopped { Duration::ZERO } else { GRACE };
        Ok(match slice {
            Some(slice) => {
                if stopped {
                    slice_retire::kill_capture(pid, &slice);
                }
                // The kernel still counts the waitable leader in the scope until it is reaped.
                self.reap(child)?;
                slice_retire::slice(&slice, grace)
            }
            None if !stopped => {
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
            None => self.retire_tree(grace, || owned::reap(child)),
        })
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

/// Runs `retirement` for the capture whose leader was `pid`, and sets `proved` only once it shows
/// the tree retired: never before it runs, and never when it could not tell. A fault after the
/// proof, such as a record that could not be removed, still fails the capture, but the tree is
/// known to be gone.
fn settle(
    scratch: &Scratch,
    pid: i32,
    proved: &std::cell::Cell<bool>,
    retirement: impl FnOnce() -> Result<(Retire, Option<String>), Failed>,
) -> Result<Retire, Failed> {
    let (retired, fault) = retirement()?;
    if retired == Retire::Unknown {
        scratch.retain_for_recovery();
        return Err(Failed::Incomplete(fault.unwrap_or_else(|| {
            "process retirement could not be confirmed".into()
        })));
    }
    proved.set(true);
    let record = scratch.path().join(format!("group-{pid}"));
    std::fs::remove_file(record).map_err(incomplete)?;
    fault.map_or(Ok(retired), |why| Err(Failed::Incomplete(why)))
}

/// In a test build, a capture with an argument that holds the text in
/// `FG_TEST_UNPROVED_RETIREMENT` reports its retirement unproved, as a capture whose census could
/// not be read does, so a caller's handling of that fault can be tested with a real process tree.
#[cfg(feature = "test-isolation")]
fn unproved_for_test(command: &Command, run: ObservedRun) -> ObservedRun {
    let needle = std::env::var("FG_TEST_UNPROVED_RETIREMENT").ok();
    let asked = std::env::var_os("FG_TEST_RUNTIME").is_some()
        && needle.is_some_and(|needle| {
            command
                .get_args()
                .any(|arg| arg.to_str().is_some_and(|arg| arg.contains(&needle)))
        });
    if !asked {
        return run;
    }
    ObservedRun {
        exit: Err(Failed::Incomplete(
            "process retirement could not be confirmed".into(),
        )),
        retired: Retired::Unproved,
        ..run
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

fn verify_completion(
    termination: drain::Termination,
    limit: Duration,
    retired: Retire,
    abandoned: bool,
) -> Result<(), Failed> {
    match (termination, retired) {
        (drain::Termination::StartupCap | drain::Termination::WorkloadCap, _) => {
            Err(Failed::Timeout(limit))
        }
        // A requested stop may need forced cleanup to finish retiring its tree.
        (drain::Termination::Natural | drain::Termination::Stopped, Retire::Clean)
        | (drain::Termination::Stopped, Retire::Killed)
            if !abandoned =>
        {
            Ok(())
        }
        _ => Err(leftovers()),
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

#[cfg(test)]
mod tests;
