//! Linux captures: a scratch claim and, when available, a systemd slice shared by a set of
//! captures, each tool started under the slice's guard or in fastgate's own subreaped tree.

use super::launch::launcher;
use super::{
    ByteBudget, Failed, GRACE, ObservedExit, ObservedRun, Output, Retired, Sink, WorkCheck, text,
    verify_completion,
};
use crate::isolation::group::{retire, tree};
use crate::isolation::systemd::cgroup::manager;
use crate::isolation::systemd::retire as slice_retire;
use crate::isolation::systemd::scope;
use crate::isolation::systemd::scope_kills::ScopeKills;
use crate::process::{Retire, drain, guard, owned};
use crate::scratch::Scratch;
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a capture without a slice waits at its end for a question to another program that runs
/// beside it. Who asks waits no longer than this for the answer either.
const QUESTION_LIMIT: Duration = Duration::from_secs(10);

/// A scratch claim and, when available, a systemd slice shared by this set of captures.
pub struct Session {
    scratch: Scratch,
    slice: Option<scope::RunSlice>,
    index: AtomicUsize,
}

pub(super) enum Placement<'a> {
    Independent,
    Leased(Option<&'a Path>),
}

pub(super) enum CaptureOutput<'a> {
    Bounded(ByteBudget),
    /// The caller owns the streams, and sees the workload's PID once it runs.
    Redirected(
        [Stdio; 2],
        &'a mut dyn FnMut(Option<u32>) -> bool,
        Option<&'a mut Option<Duration>>,
    ),
}

/// What one capture learned. A capture gives it as a whole, never as an error alone, so each way
/// out has to say whether the process tree is shown gone.
struct Ran {
    exit: Result<Output, Failed>,
    wall: Option<Duration>,
    /// The observer asked for the stop.
    stopped: bool,
    retired: Retired,
}

impl Ran {
    /// A capture that shows no tree gone.
    fn unproved(why: Failed) -> Self {
        Self {
            exit: Err(why),
            wall: None,
            stopped: false,
            retired: Retired::Unproved,
        }
    }
}

/// The target slice a capture ran in, with the OOM kills of the scope it was placed in.
struct Placed {
    slice: Option<scope::Slice>,
    kills: Option<ScopeKills>,
}

/// The kernel or systemd-oomd killed a process of the capture's scope.
fn oom_killed() -> String {
    format!(
        "a process of the capture was {}",
        crate::isolation::KILLED_FOR_MEMORY
    )
}

pub(super) static SLICES: Mutex<BTreeMap<String, scope::RunSlice>> = Mutex::new(BTreeMap::new());

impl Session {
    /// Whether this capture can own a child while the caller runs other children.
    pub fn can_overlap(&self) -> bool {
        self.slice.is_some()
    }

    /// Nothing to note here: the drop asks the slice itself whether a process is left, and keeps
    /// the scratch until a later sweep can prove its end.
    pub fn retain_for_recovery(&self) {}

    /// The verified root of this session's independent worker slices, when scoped.
    pub(super) fn capture_root(&self) -> Option<&Path> {
        self.slice.as_ref().map(|slice| slice.dir.as_path())
    }

    /// Apply the retained grant through the pinned slice and verify the hard limit.
    pub fn cap_recovery(&self, bytes: u64) -> Result<(), String> {
        use rustix::fs::{Mode, OFlags, openat};
        use std::io::Write;
        let slice = self.slice.as_ref().ok_or("missing recovery scope")?;
        let pin = slice.pin().ok_or("missing recovery scope ownership")?;
        if bytes == 0 {
            return Err("empty recovery memory allowance".into());
        }
        let fd = openat(
            pin.as_ref(),
            "memory.max",
            OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|why| why.to_string())?;
        std::fs::File::from(fd)
            .write_all(bytes.to_string().as_bytes())
            .map_err(|e| e.to_string())?;
        crate::isolation::systemd::lease::verify_memory_cap(&slice.dir, bytes).map(|_| ())
    }

    pub fn recovery_parent(&self) -> Result<Option<&Path>, String> {
        self.capture_root()
            .and_then(Path::parent)
            .map(Some)
            .ok_or_else(|| "missing recovery manager".to_owned())
    }

    pub fn recovery_scope(&self) -> Result<String, String> {
        let slice = self
            .slice
            .as_ref()
            .ok_or("cleanup requires an independently recoverable scope")?;
        let name = self
            .scratch
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid scope name")?;
        let boot = fastgate_base::process::linux::boot_id().map_err(|e| e.to_string())?;
        let claim = serde_json::to_string(slice.claim()).map_err(|e| e.to_string())?;
        serde_json::to_string(&(boot, name, claim)).map_err(|e| e.to_string())
    }

    pub fn recover_scope(record: &str) -> Result<(), String> {
        let (boot, name, claim): (String, String, String) =
            serde_json::from_str(record).map_err(|_| "invalid recovery scope")?;
        if fastgate_base::process::linux::boot_id().map_err(|e| e.to_string())? == boot {
            scope::recover(&name, &claim).map_err(|e| e.why)?;
        }
        Ok(())
    }

    pub fn new() -> Result<Self, Failed> {
        tree::with_parallel_children(|| Self::prepare(Placement::Independent))
            .map_err(Failed::Start)?
    }

    /// Use a verified enclosing lease's unit. Without one, as under a fallback lease or for
    /// captures that run one at a time, each capture runs in this process's own tree: the lease
    /// owns the cgroup and its limits, and each capture still retires its descendants.
    pub fn under<'a>(
        parent: impl Into<super::Parent<'a>>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        let placement = Placement::Leased(parent.into().0.flatten());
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

    /// The session's private folder, when it is in memory.
    pub fn memory(&self) -> Option<&Path> {
        self.scratch.memory()
    }

    /// Claim a staging folder that lives until the captured consumers retire.
    pub fn begin_staging(&self) -> std::io::Result<PathBuf> {
        let path = self.scratch.staging();
        std::fs::create_dir(&path)?;
        owned::own_scratch(self.scratch.path());
        Ok(path)
    }

    /// Callers that launch other children concurrently must use [tree::with_parallel_children].
    pub fn run(&self, command: &Command, limit: Duration, bytes: usize) -> Result<Output, Failed> {
        self.run_checked(command, limit, bytes, None)
    }

    pub fn run_checked(
        &self,
        command: &Command,
        limit: Duration,
        bytes: impl Into<ByteBudget>,
        check: Option<WorkCheck<'_>>,
    ) -> Result<Output, Failed> {
        fastgate_base::trace::observe_command(command);
        self.run_with_gate(command, limit, CaptureOutput::Bounded(bytes.into()), check)
            .exit
    }

    /// Observe a verified workload PID, or request retirement before one is available.
    /// The observer must return promptly so the supervisor can enforce its deadlines.
    /// The startup deadline covers authorization. The worker owns its workload deadlines.
    pub fn run_counted(
        &self,
        command: &Command,
        startup_limit: Duration,
        sink: Sink,
        check: WorkCheck<'_>,
        observe: &mut dyn FnMut(Option<u32>) -> bool,
        cpu: Option<&mut Option<Duration>>,
    ) -> ObservedRun {
        let streams = match streams(sink) {
            Ok(streams) => streams,
            Err(why) => {
                return ObservedRun {
                    exit: Err(start(why)),
                    wall: None,
                    // Nothing was started, so nothing is left to retire.
                    retired: Retired::Proved,
                };
            }
        };
        fastgate_base::trace::observe_command(command);
        let ran = self.run_with_gate(
            command,
            startup_limit,
            CaptureOutput::Redirected(streams, observe, cpu),
            Some(check),
        );
        let run = ObservedRun {
            exit: ran.exit.map(|output| {
                if ran.stopped {
                    ObservedExit::Stopped
                } else {
                    ObservedExit::Exited(output.code)
                }
            }),
            wall: ran.wall,
            retired: ran.retired,
        };
        #[cfg(feature = "test-isolation")]
        let run = unproved_for_test(command, run);
        run
    }

    fn run_with_gate(
        &self,
        command: &Command,
        limit: Duration,
        output: CaptureOutput<'_>,
        check: Option<WorkCheck<'_>>,
    ) -> Ran {
        let run = || self.run_owned(command, limit, output, check);
        let ran = if self.slice.is_some() {
            tree::with_parallel_children(run)
        } else {
            tree::with_exclusive_children(limit, run)
        };
        ran.unwrap_or_else(|why| Ran::unproved(Failed::Start(why)))
    }

    fn run_owned(
        &self,
        command: &Command,
        limit: Duration,
        output: CaptureOutput<'_>,
        check: Option<WorkCheck<'_>>,
    ) -> Ran {
        let index = self.index.fetch_add(1, Ordering::Relaxed);
        let slice = self.slice.as_ref().map(|scope| scope.target(index));
        let marker = self.scratch.path().join(format!("ready-{index}"));
        let (bytes, streams, observer, cpu) = match output {
            CaptureOutput::Bounded(bytes) => (bytes, None, None, None),
            CaptureOutput::Redirected(streams, observe, cpu) => {
                (ByteBudget::new(0), Some(streams), Some(observe), cpu)
            }
        };
        let redirected = streams.is_some();
        let limits = drain::Limits {
            cap: Some(limit),
            grace: GRACE,
        };
        let stop_grace = crate::process::stop_grace(1);
        let begun = launcher(command, slice.as_ref(), &marker).and_then(|mut command| {
            if let Some([out, err]) = streams {
                command.stdout(out).stderr(err);
            }
            // Even when the worker owns its execution deadlines, the startup limit must fit.
            limits.check_with_stop(stop_grace).map_err(Failed::Start)?;
            super::wait_for_room(check, limit).inspect_err(|_| {
                if owned::launches_blocked() {
                    self.scratch.retain_for_recovery();
                }
            })?;
            let started = Instant::now();
            self.start(&mut command, slice.as_ref(), check, started + limit, limit)
                .map(|begun| (started, begun))
        });
        let (started, (opened, spawned, kills)) = match begun {
            Ok(begun) => begun,
            Err(why) => return Ran::unproved(why),
        };
        let pid = opened.child.id() as i32;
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
        let mut polite_stop = || owned::terminate_child(pid);
        let polite = poll.is_some().then_some(drain::Polite {
            grace: stop_grace,
            ask: &mut polite_stop,
        });
        let observed = poll
            .as_mut()
            .map(|poll| poll as &mut dyn FnMut() -> drain::Observation);
        let captured = drain::capture_stoppable(
            crate::producer::Producer::opened(opened),
            &limits,
            started,
            bytes,
            &mut kill,
            polite,
            observed,
        )
        .map(|mut seen| {
            seen.wall = seen.wall.map(|wall| wall.saturating_sub(spawned - started));
            if redirected {
                // The caller owns and settles the output streams.
                seen.captured = [Some(Vec::new()), Some(Vec::new())];
            }
            seen
        });
        // Each command owns a fresh slice. Retirement can remove its final counter.
        if let Some(cpu) = cpu {
            *cpu = slice
                .as_ref()
                .and_then(|s| s.cpu_usec().ok().flatten())
                .map(Duration::from_micros);
        }
        self.finish(captured, Placed { slice, kills }, &marker, limit)
    }

    fn start(
        &self,
        command: &mut Command,
        slice: Option<&scope::Slice>,
        check: Option<WorkCheck<'_>>,
        deadline: Instant,
        limit: Duration,
    ) -> Result<(owned::Opened, Instant, Option<ScopeKills>), Failed> {
        let fault = |error: &io::Error| {
            Diagnostic::error(
                &codes::run::CANNOT_START,
                format!("could not start the launcher: {error}"),
            )
            .boxed()
        };
        let mut spawned = Instant::now();
        let mut kills = None;
        let mut unplaced = false;
        // When the command's own limit ends, once the wait for its slice and scope is left out.
        let mut end = deadline;
        // The scope ends as a whole on an OOM kill, and its count is taken, before the gate opens.
        let place = |pid| {
            let Some(slice) = slice else {
                return Ok(());
            };
            let began = Instant::now();
            let held = slice
                .place(pid)
                .and_then(|scope| ScopeKills::pinned(&scope, true));
            end = drain::later(deadline, began.elapsed());
            unplaced = held.is_err();
            kills = Some(held.map_err(|why| fault(&io::Error::other(why)))?);
            Ok(())
        };
        let authorize = |end, open: &mut dyn FnMut() -> fastgate_diag::Result<()>| match check {
            Some(check) => check(owned::WorkPhase::Handoff, end, open),
            None => open(),
        };
        let start = || {
            spawned = Instant::now();
            command.spawn()
        };
        let scratch = Some(self.scratch.path());
        owned::launch_in(start, scratch, Some(deadline), place, authorize, fault)
            .map(|opened| (opened, spawned, kills))
            .map_err(|error| {
                if owned::launches_blocked() {
                    self.scratch.retain_for_recovery();
                    Failed::Start(error.cause)
                } else if unplaced {
                    // The tool never ran, so it was not too slow, however late this is.
                    Failed::Start(error.cause)
                } else if Instant::now() >= end {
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
        Placed { slice, kills }: Placed,
        marker: &Path,
        limit: Duration,
    ) -> Ran {
        let mut seen = match monitored {
            Ok(seen) => seen,
            Err(failure) => {
                let (retired, ended) = self.retire(failure.child.into_child(), slice, true, false);
                return Ran {
                    retired,
                    ..Ran::unproved(ended.err().unwrap_or(Failed::Incomplete(failure.why)))
                };
            }
        };
        let wall = seen.wall;
        let stopped = seen.termination == drain::Termination::Stopped;
        let Some(child) = seen.child.take().map(crate::producer::Exited::into_child) else {
            self.scratch.retain_for_recovery();
            if slice.is_none() {
                // The exit watcher still owns the leader. Kill the tree without reaping
                // that registered PID, and keep later launches away from this handoff.
                owned::block_launches();
                let _ = tree::kill_all();
            }
            let why = Failed::Incomplete("the child's exit could not be confirmed".into());
            return Ran {
                wall,
                stopped,
                ..Ran::unproved(why)
            };
        };
        let force_kill = seen.force_killed
            || (seen.termination != drain::Termination::Natural && !stopped)
            || seen.unread.is_some();
        let (retired, ended) = self.retire(child, slice, force_kill, stopped);
        let ready = std::fs::read(marker).is_ok_and(|bytes| bytes == b"ready");
        let _ = std::fs::remove_file(marker);
        Ran {
            exit: ended.and_then(|ended| completed(seen, ended, limit, kills, ready)),
            wall,
            stopped,
            retired,
        }
    }

    /// Retires the capture's tree, and says whether it is shown gone, whatever fault follows.
    fn retire(
        &self,
        child: Child,
        slice: Option<scope::Slice>,
        force_kill: bool,
        stopped: bool,
    ) -> (Retired, Result<Retire, Failed>) {
        let pid = child.id() as i32;
        settle(&self.scratch, pid, || {
            self.retire_unit(child, slice, force_kill, stopped)
        })
    }

    /// Ends the capture's tree and reads whether it is gone, with the fault seen on the way.
    fn retire_unit(
        &self,
        child: Child,
        slice: Option<scope::Slice>,
        force_kill: bool,
        stopped: bool,
    ) -> Result<(Retire, Option<String>), Failed> {
        let pid = child.id() as i32;
        let grace = if force_kill || stopped {
            Duration::ZERO
        } else {
            GRACE
        };
        Ok(match slice {
            Some(slice) => {
                if force_kill {
                    slice_retire::kill_capture(pid, &slice);
                }
                // The kernel still counts the waitable leader in the scope until it is reaped.
                self.reap(child)?;
                slice_retire::slice(&slice, grace)
            }
            None if !force_kill => {
                self.reap(child)?;
                // One that another thread began meanwhile is none of the tool's processes, and a
                // kill would take the answer from who asked.
                fastgate_base::questions::ended(QUESTION_LIMIT);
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
        let (retired, fault) = retire::tree(grace, || reap_fault = reap().err(), |_| ());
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

/// The output of a capture whose tree `ended`, once nothing says that the tool was cut short, was
/// killed for memory or never ran.
fn completed(
    seen: drain::Drained,
    ended: Retire,
    limit: Duration,
    kills: Option<ScopeKills>,
    ready: bool,
) -> Result<Output, Failed> {
    if let Some(why) = seen.unread.or(seen.unseen) {
        return Err(Failed::Incomplete(why));
    }
    let stopped = seen.termination == drain::Termination::Stopped;
    verify_completion(seen.termination, limit, ended, seen.abandoned)?;
    if stopped {
        return Ok(Output::default());
    }
    // The watch ends the scope on a kill, but the leader may exit before it acts, so its
    // output is no pass once a kill is counted, or while one cannot be ruled out.
    if let Some(kills) = kills
        && kills.killed().map_err(Failed::Incomplete)?
    {
        return Err(Failed::Incomplete(oom_killed()));
    }
    if !ready {
        return Err(Failed::Start("could not start the launcher".into()));
    }
    let [stdout, stderr] = seen.captured;
    Ok(Output {
        code: seen.exit,
        stdout: text(stdout)?,
        stderr: text(stderr)?,
    })
}

/// Runs `retirement` for the capture whose leader was `pid`, and gives the proof beside what
/// followed. The tree is proved gone only once `retirement` shows it retired, never when it could
/// not tell. A fault after the proof, such as a record that could not be removed, still fails the
/// capture, but the tree is known to be gone.
pub(super) fn settle(
    scratch: &Scratch,
    pid: i32,
    retirement: impl FnOnce() -> Result<(Retire, Option<String>), Failed>,
) -> (Retired, Result<Retire, Failed>) {
    let (retired, fault) = match retirement() {
        Ok(ended) => ended,
        Err(why) => return (Retired::Unproved, Err(why)),
    };
    if retired == Retire::Unknown {
        scratch.retain_for_recovery();
        let why = fault.unwrap_or_else(|| "process retirement could not be confirmed".into());
        return (Retired::Unproved, Err(Failed::Incomplete(why)));
    }
    let record = scratch.path().join(format!("group-{pid}"));
    let ended = std::fs::remove_file(record)
        .map_err(incomplete)
        .and_then(|()| fault.map_or(Ok(retired), |why| Err(Failed::Incomplete(why))));
    (Retired::Proved, ended)
}

/// In a test build, a capture with an argument that holds the text in
/// `FG_TEST_UNPROVED_RETIREMENT` reports its retirement unproved, as a capture whose census could
/// not be read does, so a caller's handling of that fault can be tested with a real process tree.
#[cfg(feature = "test-isolation")]
pub(super) fn unproved_for_test(command: &Command, run: ObservedRun) -> ObservedRun {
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
        if owned::launches_blocked() {
            self.scratch.retain_for_recovery();
        }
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

pub(super) fn guarded_slice(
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
        Placement::Leased(None) => return fallback(),
    };
    owned::launching(|| open_slice(id, scratch, parent, manager)).map(Some)
}

pub(super) fn open_slice(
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

pub(in crate::process) fn stop_scopes() -> bool {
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

/// The workload's stdout and stderr for `sink`.
fn streams(sink: Sink) -> io::Result<[Stdio; 2]> {
    Ok(match sink {
        Sink::Report { file, .. } => [file.into(), Stdio::null()],
        Sink::Both(file) => [file.try_clone()?.into(), file.into()],
        Sink::Piped(pipe) => [pipe.try_clone()?.into(), pipe.into()],
    })
}

fn start(error: impl std::fmt::Display) -> Failed {
    Failed::Start(format!("could not start the launcher: {error}"))
}

fn incomplete(error: io::Error) -> Failed {
    Failed::Incomplete(error.to_string())
}
