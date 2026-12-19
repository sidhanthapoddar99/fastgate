//! Captures in producer homes of the session's own, one per capture: each tool starts placed in
//! its home before its workload runs, its output is drained within its byte budget and time limit,
//! and its home is shown empty before the capture returns. A home of its own per capture lets
//! captures run side by side, because retiring one home never waits on or ends another's tools.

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
    folder: tempfile::TempDir,
}

impl Session {
    pub fn new() -> Result<Self, Failed> {
        Ok(Self {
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
        let session = Self::new()?;
        register(session.folder.path()).map_err(Failed::Start)?;
        Ok(session)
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
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let home = Home::own(None, GRACE);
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

    /// The workload's stdout goes to `report`, or nowhere without one; its stderr goes nowhere.
    /// `observe` sees the workload's process ID from its start, since a producer here is placed
    /// before it runs, and stops it by returning true. Only the start keeps `startup_limit`; the
    /// workload's own deadlines are the caller's. A home's output always comes through pipes, so
    /// the report is drained, within the capture's largest output, and kept only when it starts
    /// with the seal `report` holds, which a workload on a pipe writes first.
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
        let stop_grace =
            crate::process::retirement_grace() + crate::process::COORDINATOR_STOP_MARGIN;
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
            cwd: &cwd,
            marker: self.folder.path().join("ready"),
        };
        let home = Home::own(None, GRACE);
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
        let mut seen = settled.drained;
        let wall = seen.wall.map(|wall| wall.saturating_sub(spawned - started));
        let stopped = seen.termination == drain::Termination::Stopped;
        let exit = match seen.unread.take().or(seen.unseen.take()) {
            Some(why) => Err(Failed::Incomplete(why)),
            None => Ok(()),
        }
        .and_then(|()| {
            let [out, _] = std::mem::take(&mut seen.captured);
            let out = out.ok_or_else(|| {
                Failed::Incomplete("the report stream did not reach its end".into())
            })?;
            if let Some(mut report) = report {
                super::sealed::keep(&mut report, &out).map_err(|e| {
                    Failed::Incomplete(format!("the report could not be kept: {e}"))
                })?;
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
                |exited| retire(home, exited, unknown_retire),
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
    match retire(home, vec![leader], unknown_retire) {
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
fn retire(home: &Home, exited: Vec<Exited>, unknown_retire: &str) -> Result<Retire, String> {
    let retired = home.retire(exited, Sharing::Exclusive);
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
mod settle_tests {
    use super::*;

    #[test]
    fn dual_monitor_and_retire_failure_preserves_monitor_cause_for_observed_and_retire_for_capture()
    {
        let failed = settle_monitor_failure("monitor broke".into(), (), |_| {
            Err("retirement failed".into())
        });
        assert!(!failed.proved);
        assert_eq!(failed.wall, None);
        // `run_redirected_observed` reads `failed.why` and marks retirement unproved.
        assert_eq!(failed.why, "monitor broke");
        // `finish` and Windows `native_case` call `into_cause()` which prefers retirement error.
        assert_eq!(failed.into_cause(), "retirement failed");

        let retired = settle_monitor_failure("monitor broke".into(), (), |_| Ok(Retire::Clean));
        assert!(retired.proved);
        assert_eq!(retired.why, "monitor broke");
        assert_eq!(retired.into_cause(), "monitor broke");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_could_not_be_made_fails_the_first_start_with_its_cause() {
        let home = Home::unmade("the Job could not be made: fixture refusal");
        let spec = Spec {
            argv: &["never-started".to_owned()],
            env: Vec::new(),
            unexported: &[],
            removed: &[],
            isolated: true,
            cwd: Path::new("."),
            marker: PathBuf::new(),
        };
        let limit = Duration::from_secs(60);
        let started = start(&home, &spec, Instant::now() + limit, limit, None);
        assert!(
            matches!(started, Err(Failed::Start(why)) if why.contains("fixture refusal")),
            "a capture reports the cause as a failed start"
        );
    }
}
