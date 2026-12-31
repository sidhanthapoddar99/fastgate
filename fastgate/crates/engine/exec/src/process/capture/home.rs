//! Captures in producer homes of the session's own, one per capture: each tool starts placed in
//! its home before its workload runs, its output is drained within its byte budget and time limit,
//! and its home is shown empty before the capture returns. A home of its own per capture lets
//! captures run side by side, because retiring one home never waits on or ends another's tools.

use super::{
    ByteBudget, Failed, GRACE, MAX_OUTPUT, ObservedExit, ObservedRun, Output, Retired, Sink,
    WorkCheck, drain, owned, text, verify_completion,
};
use crate::process::Retire;
use crate::process::owned::WorkPhase;
use crate::producer::{Check, Exited, Gate, Home, Producer, Sharing, Spec};
use fastgate_diag::codes;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[path = "home/macos.rs"]
mod os;
#[cfg(windows)]
#[path = "home/windows.rs"]
mod os;

pub struct Session {
    folder: tempfile::TempDir,
    retained: AtomicBool,
    /// Shows a later process whether this capture's commands have ended.
    scope: os::Scope,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Nothing here can find a process again by its folder, so a kept folder stays.
        if *self.retained.get_mut() || owned::launches_blocked() {
            self.folder.disable_cleanup(true);
        }
    }
}

impl Session {
    /// Keep the folder when this session ends, because a process that uses it may still live.
    pub fn retain_for_recovery(&self) {
        self.retained.store(true, Ordering::Release);
    }

    /// Whether this capture can own a child while the caller runs other children.
    pub fn can_overlap(&self) -> bool {
        true
    }

    /// Holds each command of this capture to `bytes`.
    pub fn cap_recovery(&self, bytes: u64) -> Result<(), String> {
        self.scope.cap(bytes)
    }

    /// The cgroup around the capture's own, which no capture has here.
    pub fn recovery_parent(&self) -> Result<Option<&Path>, String> {
        Ok(None)
    }

    /// What a later process needs to prove that none of this capture's commands runs any more.
    pub fn recovery_scope(&self) -> Result<String, String> {
        self.scope.record(self.folder.path())
    }

    /// Proves that no command of the capture in `record` runs any more. It ends none.
    pub fn recover_scope(record: &str) -> Result<(), String> {
        os::recover(record)
    }

    pub fn new() -> Result<Self, Failed> {
        Ok(Self {
            folder: tempfile::tempdir().map_err(|e| Failed::Start(e.to_string()))?,
            retained: AtomicBool::new(false),
            scope: os::Scope::new(),
        })
    }

    /// Placement under an enclosing unit's directory is a Linux cgroup's; here a capture runs in
    /// the tree this process already runs in.
    pub fn under<'a>(
        parent: impl Into<super::Parent<'a>>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        if parent.into().0.is_some() {
            return Err(Failed::Start("cgroup placement requires Linux".into()));
        }
        let session = Self::new()?;
        register(session.folder.path()).map_err(Failed::Start)?;
        Ok(session)
    }

    /// The session's private folder, when it is in memory, which nothing shows here.
    pub fn memory(&self) -> Option<&Path> {
        None
    }

    /// Claim a staging folder that lives until the captured consumers retire.
    pub fn begin_staging(&self) -> std::io::Result<PathBuf> {
        let path = self.folder.path().join("stage");
        std::fs::create_dir(&path)?;
        Ok(path)
    }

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
        let limits = drain::Limits {
            cap: Some(limit),
            grace: GRACE,
        };
        limits.check().map_err(Failed::Start)?;
        let argv = words(command)?;
        let cwd = folder(command)?;
        let spec = Spec {
            argv: &argv,
            env: environment(command)?,
            unexported: &[],
            removed: &[],
            // The whole environment is named above, so nothing else reaches the tool.
            isolated: true,
            low: false,
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let home = self.scope.home();
        super::wait_for_room(check, limit)?;
        let started = Instant::now();
        let deadline = started + limit;
        let producer = start(&home, &spec, deadline, limit, check)?;
        // A producer here is placed before its workload runs, so a kill always meets the workload.
        let mut kill = || {
            let _ = home.kill();
            true
        };
        let drained = drain::capture(
            producer,
            &limits,
            started,
            Into::<ByteBudget>::into(bytes),
            &mut kill,
            None,
        );
        finish(&home, drained, limit)
    }

    /// `observe` sees the workload's process ID from its start, since a producer here is placed
    /// before it runs, and stops it by returning true. Only the start keeps `startup_limit`; the
    /// workload's own deadlines are the caller's. A home's output always comes through pipes, so
    /// the output is drained, within the capture's largest output, and reaches `sink` at the end. A
    /// report is kept only when it starts with the seal its file holds, which a workload on a pipe
    /// writes first.
    pub fn run_counted(
        &self,
        command: &Command,
        startup_limit: Duration,
        sink: Sink,
        check: WorkCheck<'_>,
        observe: &mut dyn FnMut(Option<u32>) -> bool,
        cpu: Option<&mut Option<Duration>>,
    ) -> ObservedRun {
        let failed = |why: Failed| ObservedRun {
            exit: Err(why),
            wall: None,
            retired: Retired::Unproved,
        };
        let limits = drain::Limits {
            cap: Some(startup_limit),
            grace: GRACE,
        };
        let stop_grace = crate::process::stop_grace(1);
        if let Err(why) = limits.check_with_stop(stop_grace) {
            return failed(Failed::Start(why));
        }
        let (argv, cwd, env) = match (words(command), folder(command), environment(command)) {
            (Ok(argv), Ok(cwd), Ok(env)) => (argv, cwd, env),
            (Err(why), _, _) | (_, Err(why), _) | (_, _, Err(why)) => return failed(why),
        };
        let spec = Spec {
            argv: &argv,
            env,
            unexported: &[],
            removed: &[],
            isolated: true,
            low: false,
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let home = self.scope.home();
        if let Err(why) = super::wait_for_room(Some(check), startup_limit) {
            return failed(why);
        }
        let started = Instant::now();
        let deadline = started + startup_limit;
        let producer = match start(&home, &spec, deadline, startup_limit, Some(check)) {
            Ok(producer) => producer,
            Err(why) => return failed(why),
        };
        let spawned = Instant::now();
        let pid = producer.id();
        let mut poll = || {
            if observe(Some(pid)) {
                drain::Observation::Stop
            } else {
                drain::Observation::Running
            }
        };
        let mut polite_stop = || home.request_polite_stop();
        let polite = drain::Polite {
            grace: stop_grace,
            ask: &mut polite_stop,
        };
        let mut kill = || {
            let _ = home.kill();
            true
        };
        let drained = drain::capture_stoppable(
            producer,
            &limits,
            started,
            ByteBudget::new(MAX_OUTPUT),
            &mut kill,
            Some(polite),
            Some(&mut poll),
        );
        let settled = match settle_drained(
            &home,
            drained,
            "the child's exit could not be confirmed",
            "process retirement could not be confirmed",
        ) {
            Ok(settled) => settled,
            Err(failure) => {
                return ObservedRun {
                    exit: Err(Failed::Incomplete(failure.why)),
                    wall: failure
                        .wall
                        .map(|wall| wall.saturating_sub(spawned - started)),
                    retired: if failure.proved {
                        Retired::Proved
                    } else {
                        Retired::Unproved
                    },
                };
            }
        };
        if let Some(cpu) = cpu {
            *cpu = match home.cpu() {
                crate::producer::Cpu::Usec(us) => Some(Duration::from_micros(us)),
                _ => None,
            };
        }
        let mut seen = settled.drained;
        let wall = seen.wall.map(|wall| wall.saturating_sub(spawned - started));
        let stopped = seen.termination == drain::Termination::Stopped;
        let exit = match seen.unread.take().or(seen.unseen.take()) {
            Some(why) => Err(Failed::Incomplete(why)),
            None => Ok(()),
        }
        .and_then(|()| {
            let [out, err] = std::mem::take(&mut seen.captured);
            let out = out.ok_or_else(|| {
                Failed::Incomplete("the report stream did not reach its end".into())
            })?;
            super::sealed::deliver(sink, &out, &err.unwrap_or_default())
                .map_err(|e| Failed::Incomplete(format!("the report could not be kept: {e}")))
        })
        .map(|()| {
            if stopped {
                ObservedExit::Stopped
            } else {
                ObservedExit::Exited(seen.exit)
            }
        });
        ObservedRun {
            exit,
            wall,
            retired: Retired::Proved,
        }
    }
}

fn start(
    home: &Home,
    spec: &Spec<'_>,
    deadline: Instant,
    limit: Duration,
    check: Option<WorkCheck<'_>>,
) -> Result<Producer, Failed> {
    let shared = check.map(shareable);
    let mut placed = |_: u32| Ok(());
    let mut gate = Gate {
        deadline: Some(deadline),
        check: shared.as_ref().map(|check| check as &Check<'_>),
        placed: &mut placed,
    };
    home.start(spec, &mut gate).map_err(|error| {
        if owned::launches_blocked() {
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
    home: &Home,
    drained: Result<drain::Drained, drain::MonitorFailed>,
    limit: Duration,
) -> Result<Output, Failed> {
    let settled = settle_drained(
        home,
        drained,
        "the child's exit could not be confirmed",
        "process retirement could not be confirmed",
    )
    .map_err(|failure| Failed::Incomplete(failure.into_cause()))?;
    let seen = settled.drained;
    if let Some(why) = seen.unread.or(seen.unseen) {
        return Err(Failed::Incomplete(why));
    }
    verify_completion(seen.termination, limit, settled.retire, seen.abandoned)?;
    let [stdout, stderr] = seen.captured;
    Ok(Output {
        code: seen.exit,
        stdout: text(stdout)?,
        stderr: text(stderr)?,
    })
}

/// Settled result after draining a producer and proving its exclusive home empty.
pub(in crate::process) struct Settled {
    pub(in crate::process) drained: drain::Drained,
    pub(in crate::process) retire: Retire,
}

/// Failure from settling a drained producer, keeping whether retirement itself was proved, the
/// monitor cause (`why`), any separate retirement cause (`retire_why`), and the observed wall time.
pub(in crate::process) struct SettleFailed {
    pub(in crate::process) why: String,
    retire_why: Option<String>,
    pub(in crate::process) wall: Option<Duration>,
    #[cfg_attr(windows, allow(dead_code))]
    pub(in crate::process) proved: bool,
}

impl SettleFailed {
    /// Prefers the retirement error when both the monitor and home retirement failed.
    pub(in crate::process) fn into_cause(self) -> String {
        self.retire_why.unwrap_or(self.why)
    }
}

/// Reaps the drained leader and proves `home` empty. When the exit watcher kept the leader, ends
/// what the home holds and blocks later starts.
pub(in crate::process) fn settle_drained(
    home: &Home,
    drained: Result<drain::Drained, drain::MonitorFailed>,
    missing_exit: &str,
    unknown_retire: &str,
) -> Result<Settled, SettleFailed> {
    let mut seen = match drained {
        Ok(seen) => seen,
        Err(failure) => {
            return Err(settle_monitor_failure(
                failure.why,
                failure.child,
                |exited| retire(home, exited, None, unknown_retire),
            ));
        }
    };
    let Some(leader) = seen.child.take() else {
        // The exit watcher still owns the leader, so the home cannot be shown empty: end what
        // it holds and keep later starts away.
        let _ = home.kill();
        owned::block_launches();
        return Err(SettleFailed {
            why: missing_exit.to_owned(),
            retire_why: None,
            wall: seen.wall,
            proved: false,
        });
    };
    let retire_grace = stopped_retire_grace(&seen);
    match retire(home, vec![leader], retire_grace, unknown_retire) {
        Ok(retire) => Ok(Settled {
            drained: seen,
            retire,
        }),
        Err(why) => Err(SettleFailed {
            why,
            retire_why: None,
            wall: seen.wall,
            proved: false,
        }),
    }
}

/// For a stopped worker, retirement gets at most the unused stop budget (zero after a hard kill),
/// so settling the home never pushes past the coordinator's outer backstop.
fn stopped_retire_grace(seen: &drain::Drained) -> Option<Duration> {
    if seen.termination != drain::Termination::Stopped {
        return None;
    }
    let left = (!seen.force_killed)
        .then_some(seen.stop_deadline)
        .flatten()
        .map_or(Duration::ZERO, |end| {
            end.saturating_duration_since(Instant::now())
        });
    Some(left.min(GRACE))
}

fn settle_monitor_failure<T>(
    monitor_why: String,
    child: T,
    retire: impl FnOnce(Vec<T>) -> Result<Retire, String>,
) -> SettleFailed {
    match retire(vec![child]) {
        Ok(_) => SettleFailed {
            why: monitor_why,
            retire_why: None,
            wall: None,
            proved: true,
        },
        Err(retire_why) => SettleFailed {
            why: monitor_why,
            retire_why: Some(retire_why),
            wall: None,
            proved: false,
        },
    }
}

/// Reaps the leaders and proves the home empty; a tree that cannot be shown gone fails with
/// `unknown_retire` (or the home's own fault), and the home has already blocked later starts.
fn retire(
    home: &Home,
    exited: Vec<Exited>,
    grace: Option<Duration>,
    unknown_retire: &str,
) -> Result<Retire, String> {
    let retired = home.retire_within(exited, Sharing::Exclusive, grace);
    match (retired.retire, retired.fault) {
        (Retire::Unknown, fault) => Err(fault.unwrap_or_else(|| unknown_retire.to_owned())),
        (_, Some(why)) => Err(why),
        (retire, None) => Ok(retire),
    }
}

/// The queue's check as a producer start takes it, which may cross threads: the check is shared
/// only by reference, and it may be called from any thread.
fn shareable<'a>(
    check: WorkCheck<'a>,
) -> impl Fn(
    WorkPhase,
    Option<Instant>,
    &mut dyn FnMut() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<()>
+ Send
+ Sync
+ 'a {
    move |phase, at, allow| check(phase, at, allow)
}

/// Each capture's home ends with its session, so none is left for a stop to end.
pub(in crate::process) fn stop_scopes() -> bool {
    true
}

/// The program, then its arguments, as text.
fn words(command: &Command) -> Result<Vec<String>, Failed> {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|word| {
            word.to_str()
                .map(str::to_owned)
                .ok_or_else(|| Failed::Start("a word of the command is not UTF-8".into()))
        })
        .collect()
}

/// The folder the tool starts in: the command's own, or this process's.
fn folder(command: &Command) -> Result<PathBuf, Failed> {
    match command.get_current_dir() {
        Some(dir) => Ok(dir.to_path_buf()),
        None => std::env::current_dir().map_err(|e| Failed::Start(e.to_string())),
    }
}

/// Every variable the tool gets: this process's own, then the command's sets and removals, each name compared the way the platform compares names.
fn environment(command: &Command) -> Result<Vec<(String, String)>, Failed> {
    let text = |value: &std::ffi::OsStr| {
        value
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| Failed::Start("a variable of the command is not UTF-8".into()))
    };
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        // A variable this process holds that is not text cannot reach the tool unchanged.
        env.insert(fastgate_base::env::fold_name(text(&name)?), text(&value)?);
    }
    for (name, value) in command.get_envs() {
        let name = fastgate_base::env::fold_name(text(name)?);
        match value {
            Some(value) => env.insert(name, text(value)?),
            None => env.remove(&name),
        };
    }
    Ok(env.into_iter().collect())
}

#[cfg(test)]
mod tests;
