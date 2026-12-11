//! Captures in a producer home of the session's own: each tool starts placed in the home before
//! its workload runs, its output is drained within its byte budget and time limit, and the home
//! is shown empty before the capture returns.

use super::{
    ByteBudget, Failed, GRACE, MAX_OUTPUT, ObservedExit, ObservedRun, Output, Retired, WorkCheck,
    drain, owned, text, verify_completion,
};
use crate::isolation::Unit;
use crate::process::Retire;
use crate::process::owned::WorkPhase;
use crate::producer::{Check, Exited, Gate, Home, Producer, Sharing, Spec};
use fastgate_diag::codes;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub struct Session {
    home: Home,
    folder: tempfile::TempDir,
}

impl Session {
    pub fn new() -> Result<Self, Failed> {
        Ok(Self {
            home: Home::capture(GRACE).map_err(Failed::Start)?,
            folder: tempfile::tempdir().map_err(|e| Failed::Start(e.to_string()))?,
        })
    }

    /// Placement under an enclosing unit's directory is a Linux cgroup's; here a capture runs in
    /// the tree this process already runs in.
    pub fn under(
        parent: Option<&Unit>,
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        if parent.is_some() {
            return Err(Failed::Start("cgroup placement requires Linux".into()));
        }
        Self::in_lease_tree(register)
    }

    pub fn in_lease_tree(
        register: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, Failed> {
        let session = Self::new()?;
        register(session.folder.path()).map_err(Failed::Start)?;
        Ok(session)
    }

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

    /// A producer here has no input pipe, so a capture that brings input is refused.
    pub fn run_checked(
        &self,
        command: &Command,
        isolated: bool,
        input: Vec<u8>,
        limit: Duration,
        bytes: impl Into<ByteBudget>,
        check: Option<WorkCheck<'_>>,
    ) -> Result<Output, Failed> {
        if !input.is_empty() {
            return Err(Failed::Start("a tool here cannot be given input".into()));
        }
        let limits = drain::Limits {
            cap: Some(limit),
            grace: GRACE,
        };
        limits.check().map_err(Failed::Start)?;
        let argv = words(command)?;
        let cwd = folder(command)?;
        let spec = Spec {
            argv: &argv,
            env: environment(command, isolated)?,
            unexported: &[],
            // The whole environment is named above, so nothing else reaches the tool.
            isolated: true,
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let started = Instant::now();
        let deadline = started + limit;
        let producer = self.start(&spec, deadline, limit, check)?;
        // A producer here is placed before its workload runs, so a kill always meets the workload.
        let mut kill = || {
            let _ = self.home.kill();
            true
        };
        let drained = drain::capture(producer, &limits, started, bytes.into(), &mut kill);
        self.finish(drained, limit)
    }

    /// The workload's stdout goes to `report`, or nowhere without one; its stderr goes nowhere.
    /// `observe` sees the workload's process ID from its start, since a producer here is placed
    /// before it runs, and stops it by returning true. Only the start keeps `startup_limit`; the
    /// workload's own deadlines are the caller's. A home's output always comes through pipes, so
    /// the report is drained and then written whole, within the capture's largest output.
    pub fn run_redirected_observed(
        &self,
        command: &Command,
        startup_limit: Duration,
        report: Option<std::fs::File>,
        check: WorkCheck<'_>,
        observe: &mut dyn FnMut(Option<u32>) -> bool,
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
        if let Err(why) = limits.check() {
            return failed(Failed::Start(why));
        }
        let (argv, cwd, env) = match (words(command), folder(command), environment(command, false))
        {
            (Ok(argv), Ok(cwd), Ok(env)) => (argv, cwd, env),
            (Err(why), _, _) | (_, Err(why), _) | (_, _, Err(why)) => return failed(why),
        };
        let spec = Spec {
            argv: &argv,
            env,
            unexported: &[],
            isolated: true,
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let started = Instant::now();
        let deadline = started + startup_limit;
        let producer = match self.start(&spec, deadline, startup_limit, Some(check)) {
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
        let mut kill = || {
            let _ = self.home.kill();
            true
        };
        let drained = drain::capture_observed(
            producer,
            &limits,
            started,
            ByteBudget::new(MAX_OUTPUT),
            &mut kill,
            Some(&mut poll),
        );
        let mut seen = match drained {
            Ok(seen) => seen,
            Err(failure) => {
                let proved = self.retire(vec![failure.child]).is_ok();
                return ObservedRun {
                    exit: Err(Failed::Incomplete(failure.why)),
                    wall: None,
                    retired: if proved {
                        Retired::Proved
                    } else {
                        Retired::Unproved
                    },
                };
            }
        };
        let wall = seen.wall.map(|wall| wall.saturating_sub(spawned - started));
        let Some(leader) = seen.child.take() else {
            let _ = self.home.kill();
            owned::block_launches();
            return ObservedRun {
                exit: Err(Failed::Incomplete(
                    "the child's exit could not be confirmed".into(),
                )),
                wall,
                retired: Retired::Unproved,
            };
        };
        let retired = self.retire(vec![leader]);
        let proved = retired.is_ok();
        let stopped = seen.termination == drain::Termination::Stopped;
        let exit = retired
            .and_then(|_| match seen.unread.take().or(seen.unseen.take()) {
                Some(why) => Err(Failed::Incomplete(why)),
                None => Ok(()),
            })
            .and_then(|()| {
                let [out, _] = std::mem::take(&mut seen.captured);
                let out = out.ok_or_else(|| {
                    Failed::Incomplete("the report stream did not reach its end".into())
                })?;
                if let Some(mut report) = report {
                    use std::io::Write;
                    report
                        .write_all(&out)
                        .map_err(|e| Failed::Incomplete(format!("the report could not be kept: {e}")))?;
                }
                Ok(())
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
            retired: if proved {
                Retired::Proved
            } else {
                Retired::Unproved
            },
        }
    }

    fn start(
        &self,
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
        self.home.start(spec, &mut gate).map_err(|error| {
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
        &self,
        drained: Result<drain::Drained, drain::MonitorFailed>,
        limit: Duration,
    ) -> Result<Output, Failed> {
        let mut seen = match drained {
            Ok(seen) => seen,
            Err(failure) => {
                self.retire(vec![failure.child])?;
                return Err(Failed::Incomplete(failure.why));
            }
        };
        let Some(leader) = seen.child.take() else {
            // The exit watcher still owns the leader, so the home cannot be shown empty: end what
            // it holds and keep later starts away.
            let _ = self.home.kill();
            owned::block_launches();
            return Err(Failed::Incomplete(
                "the child's exit could not be confirmed".into(),
            ));
        };
        let retired = self.retire(vec![leader])?;
        if let Some(why) = seen.unread.or(seen.unseen) {
            return Err(Failed::Incomplete(why));
        }
        verify_completion(seen.termination, limit, retired, seen.abandoned)?;
        let [stdout, stderr] = seen.captured;
        Ok(Output {
            code: seen.exit,
            stdout: text(stdout)?,
            stderr: text(stderr)?,
        })
    }

    /// Reaps the leaders and proves the home empty; a tree that cannot be shown gone fails the
    /// capture, and the home has already blocked later starts.
    fn retire(&self, exited: Vec<Exited>) -> Result<Retire, Failed> {
        let retired = self.home.retire(exited, Sharing::Exclusive);
        match (retired.retire, retired.fault) {
            (Retire::Unknown, fault) => {
                Err(Failed::Incomplete(fault.unwrap_or_else(|| {
                    "process retirement could not be confirmed".into()
                })))
            }
            (_, Some(why)) => Err(Failed::Incomplete(why)),
            (retire, None) => Ok(retire),
        }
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

/// Every variable the tool gets: this process's own unless `isolated`, then the command's sets
/// and removals, each name compared the way the platform compares names.
fn environment(command: &Command, isolated: bool) -> Result<Vec<(String, String)>, Failed> {
    let text = |value: &std::ffi::OsStr| {
        value
            .to_str()
            .map(str::to_owned)
            .ok_or_else(|| Failed::Start("a variable of the command is not UTF-8".into()))
    };
    let mut env = BTreeMap::new();
    if !isolated {
        for (name, value) in std::env::vars_os() {
            // A variable this process holds that is not text cannot reach the tool unchanged.
            env.insert(fastgate_base::env::fold_name(text(&name)?), text(&value)?);
        }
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
