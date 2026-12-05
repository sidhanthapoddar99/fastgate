//! `fastgate queue exec -- <command>`: run a command under a lease. It waits its turn, runs with
//! the lease's width in the variables its tools read, in a systemd scope of its own, and its lease
//! lasts until every process it started has exited. The caller can name a repeatable workload
//! whose own scope supplies resource estimates for later admissions.

#[cfg(target_os = "linux")]
mod attempt;
mod request;
mod sizing;

#[cfg(target_os = "linux")]
use super::capture;
#[cfg(target_os = "linux")]
use attempt::{Attempt, Runner};
use sizing::Sizing;

use super::open;
use super::project::project;
use super::show::duration;
use crate::commands::load_args::config_file_arg;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::queue as code};
#[cfg(target_os = "linux")]
use fastgate_queue::Finished;
#[cfg(target_os = "linux")]
use fastgate_queue::Launch;
use fastgate_queue::history::Measured;
use fastgate_queue::launch::Interrupt;
#[cfg(target_os = "linux")]
use fastgate_queue::launch::StartWait;
use fastgate_queue::{Ask, Class, Ended, Priority, RunId, bytes};
#[cfg(not(target_os = "linux"))]
use fastgate_store::logs::TextLog;
use fastgate_store::{Area, logs::Activity};
use serde::Serialize;
use std::ffi::OsString;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;

pub fn command() -> Command {
    Command::new("exec")
        .about("Run a command under a lease: wait for its share of the machine, then run it")
        .long_about(
            "Wait in the machine queue until the threads and memory asked for fit beside every \
             other fastgate run and the reserve, then run the command with the lease's width in \
             CARGO_BUILD_JOBS, RUST_TEST_THREADS, CMAKE_BUILD_PARALLEL_LEVEL and \
             CTEST_PARALLEL_LEVEL. The lease lasts until every process the command started has \
             exited. Admission waits up to one hour. The command runs in the platform supervisor; processes it leaves \
             behind are stopped a few seconds after it exits. A foreground interrupt requests \
             retirement and exits 130. Under --json its output goes to a log file the report names. The project is the one around the current folder.",
        )
        .arg(config_file_arg())
        .arg(Arg::new("threads").long("threads").value_name("N|MIN-MAX").default_value("1")
            .help("Threads to ask for: a count, or a range to take as many as fit"))
        .arg(Arg::new("memory").long("memory").value_name("SIZE")
            .help("Memory to ask for, such as 4GiB [default: 1GiB per thread]"))
        .arg(Arg::new("estimate").long("estimate").value_name("KEY")
            .help("Use measured peaks for admission and keep the requested memory limit."))
        .arg(Arg::new("target").long("target").value_name("NAME").default_value("exec")
            .help("What the command checks, as `queue` shows it"))
        .arg(Arg::new("edit").long("edit").action(ArgAction::SetTrue)
            .help("Give an edit-loop run priority until another job reaches the starvation limit"))
        .arg(Arg::new("no-wait").long("no-wait").action(ArgAction::SetTrue)
            .help("Exit 3 with the run's place instead of waiting when it does not fit now"))
        .arg(Arg::new("run").long("run").value_name("ID")
            .help("The run's ID [default: a new one]"))
        .arg(Arg::new("command").value_name("COMMAND").required(true).num_args(1..).last(true)
            .value_parser(clap::value_parser!(OsString))
            .help("The command and its arguments, after `--`"))
}

/// What `exec` reports.
#[derive(Debug, Serialize)]
struct Report {
    run: RunId,
    project: String,
    target: String,
    class: Class,
    priority: Priority,
    threads: u32,
    memory: u64,
    requested: Requested,
    waited_ms: u64,
    wall_ms: u64,
    /// `exited`, `cancelled` or `not-run`.
    ended: &'static str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    /// What the run's own scope measured.
    measured: Option<Measured>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_ms: Option<u64>,
    tmpfs: Option<fastgate_queue::launch::TempUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_wait: Option<fastgate_queue::launch::HandoffWait>,
    /// Processes left in the run's slice after the command exited, which were stopped.
    left: usize,
    /// Under `--json`, the file that holds the command's output.
    output: Option<PathBuf>,
}

#[derive(Debug, Serialize)]
struct Requested {
    threads_min: u32,
    threads_max: u32,
    memory: u64,
}

impl From<&Ask> for Requested {
    fn from(ask: &Ask) -> Self {
        Self {
            threads_min: ask.threads_min,
            threads_max: ask.threads_max,
            memory: ask.memory,
        }
    }
}

#[cfg(target_os = "linux")]
pub fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (home, mut queue, mut warnings) = open()?;
    let logs = home.path(Area::Logs);
    let _activity = ctx
        .json
        .then(|| Activity::start(&logs))
        .transpose()
        .map_err(log_fault)?;
    let project = project(&queue, m, &mut warnings)?;
    let mut request = request::request(&project, m)?;
    let requested = Requested::from(&request.ask);
    let argv: Vec<OsString> = m
        .get_many::<OsString>("command")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let sizing = m
        .get_one::<String>("estimate")
        .map(|key| Sizing::load(&queue, &mut request, key))
        .transpose()?;
    let cwd = std::env::current_dir().map_err(|error| {
        Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("the current directory is unreadable: {error}"),
        )
    })?;
    queue
        .disk_paths
        .extend(fastgate_run::builds::output_env(&cwd, |_| None));
    queue.disk_paths.push(cwd);
    let no_wait = m.get_flag("no-wait");
    let (wait, memory_wait) =
        queue.prepare_exec(no_wait, fastgate_workspace::config::DEFAULT_TIMEOUT)?;
    let _pressure = fastgate_queue::pressure::record(&queue, &home);
    let (target, priority) = (request.target.clone(), request.priority);
    let interrupt = Interrupt::catch().map_err(|error| {
        Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("could not watch for a foreground interrupt: {error}"),
        )
    })?;
    let runner = Runner {
        ctx,
        queue: &queue,
        argv: &argv,
        interrupt: &interrupt,
        wait,
        memory_wait,
        logs: &logs,
    };
    let attempt = runner.start(request, sizing.is_some())?;
    let interrupted = interrupt.requested();
    if !interrupted && let (Some(sizing), Ok(Some(finished))) = (&sizing, &attempt.finished) {
        warnings.extend(sizing.record(finished));
    }
    let Attempt {
        lease,
        finished,
        output,
        ..
    } = attempt;
    let finished = match finished {
        Err(fault) if interrupted => {
            return Ok(interrupted_outcome(lease.run(), warnings, fault, output));
        }
        result => result?,
    };
    let ended = match finished.as_ref().map(|f| &f.ended) {
        None | Some(Ended::Cancelled(None)) if interrupted => {
            Ended::NotRun("interrupted before the command started".to_owned())
        }
        Some(Ended::Exited(status)) if interrupted => Ended::Cancelled(Some(*status)),
        Some(ended) => ended.clone(),
        None => Ended::Cancelled(None),
    };
    warnings.extend(warn(&lease, &ended, finished.as_ref()));
    let status = match &ended {
        Ended::Exited(s) | Ended::Cancelled(Some(s)) => Some(*s),
        _ => None,
    };
    let report = Report {
        run: lease.run().clone(),
        project: project.id,
        target,
        class: lease.record().ticket.who.class,
        priority,
        threads: lease.threads(),
        memory: lease.memory(),
        requested,
        waited_ms: lease.waited().as_millis() as u64,
        wall_ms: finished.as_ref().map_or(0, |f| f.wall_ms),
        ended: match ended {
            Ended::Exited(_) => "exited",
            Ended::Cancelled(_) => "cancelled",
            Ended::NotRun(_) => "not-run",
            Ended::Retired(_) => "retired",
        },
        exit_code: status.and_then(|s| s.code()),
        signal: status.and_then(|s| s.signal()),
        left: finished.as_ref().map_or(0, |f| f.left),
        measured: finished.as_ref().and_then(|f| f.measured),
        expected_ms: lease.record().ticket.expected_ms,
        handoff_wait: finished.as_ref().and_then(|f| f.handoff_wait.clone()),
        tmpfs: finished.and_then(|f| f.temp),
        output,
    };
    let outcome = outcome(report, &ended, &argv, warnings)?;
    Ok(if interrupted {
        outcome.exit(Exit::Interrupted)
    } else {
        outcome
    })
}

#[cfg(target_os = "linux")]
fn interrupted_outcome(
    run: &RunId,
    warnings: Vec<Diagnostic>,
    fault: Failure,
    output: Option<PathBuf>,
) -> Outcome {
    let mut report = Outcome::new()
        .exit(Exit::Interrupted)
        .diagnostics(warnings)
        .diagnostics(fault.0);
    let mut stopped = Diagnostic::error(&code::CANCELLED, format!("run {run} was interrupted"));
    if let Some(path) = output {
        stopped = stopped.note(format!("captured output is in {}", path.display()));
        report = report.field("output", &path);
    }
    report.diagnostic(stopped)
}

#[cfg(target_os = "linux")]
enum Destination<'a> {
    Log(&'a std::path::Path, std::fs::File),
    Inherit,
}

/// Starts the command under the lease, its output in the log at `output` when one is named, and
/// waits for it; `None` when the run was cancelled before it started.
#[cfg(target_os = "linux")]
fn launch(
    lease: &mut fastgate_queue::Lease,
    argv: &[OsString],
    output: Destination<'_>,
    memory_wait: StartWait,
    interrupt: &Interrupt,
    duplicate: impl FnOnce(
        &std::os::unix::net::UnixStream,
    ) -> std::io::Result<std::os::unix::net::UnixStream>,
) -> Result<Option<Finished>, Failure> {
    let run = lease.run().clone();
    let failure = |e: std::io::Error| {
        Diagnostic::error(
            &code::QUEUE_IO,
            format!("output for run {run} could not be recorded: {e}"),
        )
    };
    let (captures, streams) = match output {
        Destination::Log(path, file) => {
            let (capture, out, err) =
                capture::Capture::start(file, argv, duplicate).map_err(|e| {
                    Failure::from(Diagnostic::error(
                        &code::QUEUE_IO,
                        format!("{} could not capture output: {e}", path.display()),
                    ))
                })?;
            (vec![capture], Some((out, err)))
        }
        Destination::Inherit if std::env::var_os(capture::INHERITED).is_some() => {
            let (captures, out, err) = capture::Capture::forward(argv).map_err(failure)?;
            (captures, Some((out, err)))
        }
        Destination::Inherit => (Vec::new(), None),
    };
    let launched = lease.launch_observed(argv, memory_wait, interrupt, |cmd| {
        if let Some((out, err)) = streams {
            cmd.stdout(out).stderr(err).env(capture::INHERITED, "1");
        }
    });
    let finished = launched.and_then(|launched| match launched {
        Launch::Cancelled => Ok(None),
        Launch::Started(started) => {
            started
                .wait_observed(interrupt, |_| {})
                .map(Some)
                .map_err(|fault| {
                    if interrupt.requested() {
                        Box::new((*fault).note("retirement was not proved"))
                    } else {
                        fault
                    }
                })
        }
    });
    let mut capture_faults = capture::finish_all(captures)
        .into_iter()
        .map(failure)
        .collect::<Vec<_>>();
    match finished {
        Err(fault) if interrupt.requested() => {
            capture_faults.insert(0, *fault);
            Err(capture_faults.into())
        }
        _ if !capture_faults.is_empty() => Err(capture_faults.into()),
        result => Ok(result?),
    }
}

/// The warnings a finished run earns: a run that could not be measured, and processes it left.
#[cfg(target_os = "linux")]
fn warn(
    lease: &fastgate_queue::Lease,
    ended: &Ended,
    finished: Option<&Finished>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let unmeasured = finished.and_then(|f| f.unmeasured.as_deref());
    if !lease.is_inherited() && unmeasured == Some(fastgate_queue::launch::FALLBACK_WARNING) {
        let why = format!(
            "run {}: {}",
            lease.run(),
            fastgate_queue::launch::FALLBACK_WARNING
        );
        out.push(Diagnostic::warning(&code::NOT_MEASURED, why));
    } else if let Some(why) =
        unmeasured.filter(|_| !lease.is_inherited() && matches!(ended, Ended::Exited(_)))
    {
        let why = format!("run {}: {why}, so the run was not measured", lease.run());
        out.push(Diagnostic::warning(&code::NOT_MEASURED, why));
    }
    for why in finished.map_or(&[][..], |f| &f.warnings[..]) {
        out.push(Diagnostic::warning(
            &code::WEIGHT_REFUSED,
            format!("run {}: {why}", lease.run()),
        ));
    }
    let left = finished.map_or(0, |f| f.left);
    if left > 0 {
        let why = format!(
            "run {}: {left} processes were still running after the command exited, and were stopped",
            lease.run()
        );
        out.push(Diagnostic::warning(&code::LEFT_BEHIND, why));
    }
    out
}

fn log_fault(error: impl std::fmt::Display) -> Failure {
    Diagnostic::error(&code::QUEUE_IO, format!("queue output log: {error}")).into()
}

fn log_file(root: &std::path::Path, run: &RunId) -> Result<(std::fs::File, PathBuf), Failure> {
    tempfile::Builder::new()
        .prefix(&format!("queue-{run}-"))
        .suffix(".log")
        .tempfile_in(root)
        .map_err(log_fault)?
        .keep()
        .map_err(log_fault)
}

fn outcome(
    r: Report,
    ended: &Ended,
    argv: &[OsString],
    warnings: Vec<Diagnostic>,
) -> Result<Outcome, Failure> {
    let program = std::path::Path::new(&argv[0]);
    let shown = program
        .file_name()
        .unwrap_or(argv[0].as_os_str())
        .to_string_lossy();
    let peak = r
        .measured
        .map(|m| format!(", peak {}", bytes(m.peak)))
        .unwrap_or_default();
    let how = match (ended, r.exit_code, r.signal) {
        (Ended::NotRun(why), ..) => format!("could not start it: {why}"),
        (Ended::Retired(why), ..) => format!("was stopped: {why}"),
        (Ended::Cancelled(None), ..) => "was cancelled before it started".to_owned(),
        (Ended::Cancelled(Some(_)), ..) => "was cancelled".to_owned(),
        (_, Some(c), _) => format!("exited {c}"),
        (_, None, Some(s)) => format!("was ended by signal {s}"),
        _ => "ended".to_owned(),
    };
    let mut text = format!(
        "run {} ran `{shown}` with {} threads and {} after waiting {}: {how} in {}{peak}\n",
        r.run,
        r.threads,
        bytes(r.memory),
        duration(r.waited_ms),
        duration(r.wall_ms)
    );
    if let Some(usage) = &r.tmpfs {
        text.push_str(&usage.summary());
        text.push('\n');
    }
    if let Some(wait) = &r.handoff_wait {
        text.push_str(&format!(
            "handoff retried {} times over {} ms. Last reason: {}\n",
            wait.retries, wait.wait_ms, wait.reason,
        ));
    }
    let failure = match (ended, r.exit_code) {
        (Ended::Exited(_), Some(0)) => None,
        (Ended::Cancelled(_), _) => Some(Diagnostic::error(
            &code::CANCELLED,
            format!("run {} was cancelled", r.run),
        )),
        (Ended::NotRun(why), _) => Some(Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("run {} could not start `{shown}`: {why}", r.run),
        )),
        (Ended::Retired(why), _) => Some(Diagnostic::error(
            &code::FLOOR_BROKEN,
            format!("run {} was stopped: {why}", r.run),
        )),
        // A command's own exit 3 says it could not run, as fastgate's does.
        (_, Some(3)) => Some(Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("run {}: `{shown}` exited 3 and could not run", r.run),
        )),
        (_, Some(c)) => Some(Diagnostic::error(
            &code::COMMAND_FAILED,
            format!("run {}: `{shown}` exited {c}", r.run),
        )),
        (_, None) => Some(Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("run {}: `{shown}` {how}", r.run),
        )),
    };
    let out = Outcome::new().text(text).diagnostics(warnings);
    let out = match failure {
        Some(d) => out.diagnostic(d),
        None => out,
    };
    Ok(out.field("exec", &r).next("fastgate queue"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests;

#[cfg(not(target_os = "linux"))]
pub fn run(ctx: &Ctx, args: &ArgMatches) -> Result<Outcome, Failure> {
    use crate::commands::portable;
    use fastgate_queue::Wait;
    let (home, mut queue, mut warnings) = open()?;
    let logs = home.path(Area::Logs);
    let activity = ctx
        .json
        .then(|| Activity::start(&logs))
        .transpose()
        .map_err(log_fault)?;
    let project = project(&queue, args, &mut warnings)?;
    let mut request = request::request(&project, args)?;
    let requested = Requested::from(&request.ask);
    let sizing = args
        .get_one::<String>("estimate")
        .map(|key| Sizing::load(&queue, &mut request, key))
        .transpose()?;
    let (target, class, priority) = (request.target.clone(), request.class, request.priority);
    queue.disk_paths.push(project.root);
    let argv: Vec<OsString> = args
        .get_many::<OsString>("command")
        .expect("required")
        .cloned()
        .collect();
    let (program, arguments) = argv.split_first().expect("a program");
    let mut command =
        fastgate_exec::supervisor::command(program, arguments).map_err(portable::fault)?;
    let wait = if args.get_flag("no-wait") {
        Wait::No
    } else {
        Wait::Until(portable::deadline())
    };
    let interrupt = Interrupt::catch().map_err(portable::fault)?;
    let run = request.run.clone();
    let mut lease = queue.admit_observed(request, wait, &interrupt, &mut |verdict| {
        ctx.admission.observe(&run, &target, verdict);
    })?;
    let (output, capture) = if let Some(activity) = activity {
        let (file, path) = log_file(&logs, lease.run())?;
        let (mut read, write) = std::io::pipe().map_err(log_fault)?;
        command
            .stdout(write.try_clone().map_err(log_fault)?)
            .stderr(write);
        let capture = std::thread::Builder::new()
            .spawn(move || {
                let _activity = activity;
                std::io::copy(&mut read, &mut TextLog::new(file))
            })
            .map_err(log_fault)?;
        (Some(path), Some(capture))
    } else {
        (None, None)
    };
    let started = lease.launch_command(&mut command, &interrupt);
    drop(command);
    let finished = started?.wait_observed(&interrupt, None)?;
    if let Some(capture) = capture {
        capture
            .join()
            .map_err(|_| log_fault("output reader stopped"))?
            .map_err(log_fault)?;
    }
    if let Some(sizing) = sizing {
        warnings.extend(sizing.record(&finished));
    }
    let status = match &finished.ended {
        Ended::Exited(status) | Ended::Cancelled(Some(status)) => Some(*status),
        _ => None,
    };
    let report = Report {
        run: lease.run().clone(),
        project: project.id,
        target,
        class,
        priority,
        threads: lease.threads(),
        memory: lease.memory(),
        requested,
        waited_ms: lease.waited().as_millis() as u64,
        wall_ms: finished.wall_ms,
        ended: match &finished.ended {
            Ended::Exited(_) => "exited",
            Ended::Cancelled(_) => "cancelled",
            Ended::NotRun(_) => "not-run",
            Ended::Retired(_) => "retired",
        },
        exit_code: status.and_then(|status| status.code()),
        #[cfg(unix)]
        signal: status.and_then(|status| status.signal()),
        #[cfg(windows)]
        signal: None,
        measured: finished.measured,
        expected_ms: lease.record().ticket.expected_ms,
        handoff_wait: finished.handoff_wait,
        tmpfs: finished.temp,
        left: finished.left,
        output,
    };
    let result = outcome(report, &finished.ended, &argv, warnings)?;
    Ok(if interrupt.requested() {
        result.exit(Exit::Interrupted)
    } else {
        result
    })
}
