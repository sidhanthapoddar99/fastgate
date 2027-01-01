//! `fastgate queue exec -- <command>`: run a command under a lease. It waits its turn, runs with
//! the lease's width in the variables its tools read, in a systemd scope of its own, and its lease
//! lasts until every process it started has exited. The caller can name a repeatable workload
//! whose own scope supplies resource estimates for later admissions.

mod jobs;
mod request;
mod sizing;

use super::capture;
use sizing::Sizing;

use super::open;
use super::project::project;
use crate::commands::load_args::config_file_arg;
use crate::commands::open_ends;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fastgate_base::RunId;
use fastgate_base::format::{bytes, duration};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::history::Measured;
use fastgate_queue::launch::{Interrupt, StartWait, retirement_code};
use fastgate_queue::{Ended, Finished, Lease, Queue};
use fastgate_schedule::{Ask, Class, Priority, Request, Wait};
use fastgate_store::{Area, logs::Activity};
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) fn command() -> Command {
    Command::new("exec")
        .about("Run a command under a lease: wait for its share of the machine, then run it")
        .long_about(
            "Wait in the machine queue until the threads and memory asked for fit beside every \
             other fastgate run and the reserve, then run the command with the lease's width in \
             CARGO_BUILD_JOBS, RUST_TEST_THREADS, CMAKE_BUILD_PARALLEL_LEVEL, \
             CTEST_PARALLEL_LEVEL and PYTEST_XDIST_AUTO_NUM_WORKERS. The lease lasts until every process the command started has \
             exited. Admission waits up to one hour. The command runs in the platform supervisor; processes it leaves \
             behind are stopped a few seconds after it exits. A foreground interrupt requests \
             retirement and exits 130. Under --json its output goes to a log file the report names. The project is the one around the current folder.",
        )
        .arg(config_file_arg())
        .arg(crate::commands::load_args::set_arg().help("Override reserve.cpu, reserve.memory or reserve.memory-floor for this command"))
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

/// Who asked and for what, kept from the request before admission takes it.
struct Asked {
    project: String,
    target: String,
    requested: Requested,
}

impl Report {
    fn new(
        asked: Asked,
        lease: &Lease,
        ended: &Ended,
        finished: Option<&Finished>,
        output: Option<PathBuf>,
    ) -> Self {
        let status = match ended {
            Ended::Exited(s) | Ended::Cancelled(Some(s)) => Some(*s),
            _ => None,
        };
        Self {
            run: lease.run().clone(),
            project: asked.project,
            target: asked.target,
            class: lease.record().ticket.who.class,
            priority: lease.record().ticket.who.priority,
            threads: lease.threads(),
            memory: lease.memory(),
            requested: asked.requested,
            waited_ms: lease.waited().as_millis() as u64,
            wall_ms: finished.map_or(0, |f| f.wall_ms),
            ended: match ended {
                Ended::Exited(_) => "exited",
                Ended::Cancelled(_) => "cancelled",
                Ended::NotRun(_) => "not-run",
                Ended::Retired(_) => "retired",
            },
            exit_code: status.and_then(|s| s.code()),
            signal: status
                .as_ref()
                .and_then(fastgate_base::process::ending::exit_signal),
            left: finished.map_or(0, |f| f.left),
            measured: finished.and_then(|f| f.measured),
            expected_ms: lease.record().ticket.expected_ms,
            handoff_wait: finished.and_then(|f| f.handoff_wait.clone()),
            output,
        }
    }
}

pub(super) fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let sets = m.get_many::<String>("set").into_iter().flatten();
    let sets: Vec<String> = sets.cloned().collect();
    let (home, mut queue, mut warnings) = open(&sets)?;
    let logs = home.path(Area::Logs);
    let _activity = ctx
        .json
        .then(|| Activity::start(&logs))
        .transpose()
        .map_err(log_fault)?;
    let project = project(m, &mut warnings)?;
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
        .extend(fastgate_lang_rust::builds::output_env(&cwd, |_| None));
    queue.disk_paths.push(cwd);
    let no_wait = m.get_flag("no-wait");
    let (wait, memory_wait) =
        queue.prepare_exec(no_wait, fastgate_workspace::config::DEFAULT_TIMEOUT)?;
    if request.ask.threads_min < request.ask.threads_max && jobs::follows(&argv) {
        queue.follow_jobs();
    }
    let target = request.target.clone();
    let interrupt = Interrupt::catch().map_err(|error| {
        Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("could not watch for a foreground interrupt: {error}"),
        )
    })?;
    let mut lease = admit(ctx, &queue, request, wait, &interrupt)?;
    warnings.append(&mut lease.not_ended);
    let log = ctx.json.then(|| log_file(&logs, lease.run())).transpose()?;
    let output = log.as_ref().map(|(_, path)| path.clone());
    let mut finished = launch(
        &mut lease,
        &queue.limits,
        &argv,
        log,
        memory_wait,
        &interrupt,
        fastgate_base::pipe::Writer::try_clone,
    );
    if sizing.is_some()
        && let Ok(Some(finished)) = &mut finished
    {
        sizing::use_kernel_peak(finished);
    }
    if let Some(path) = &output {
        retain_log(path);
    }
    let interrupted = interrupt.requested();
    if !lease.is_inherited() {
        // Every fastgate command under the lease is over, and one that a stop reached has settled
        // its notes. So what is left was killed, also when a script went on after it and ended well.
        open_ends::end_lost((&home, &project.id), lease.run().as_str(), false);
    }
    if !interrupted && let (Some(sizing), Ok(Some(finished))) = (&sizing, &finished) {
        warnings.extend(sizing.record(finished));
    }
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
    let asked = Asked {
        project: project.id.as_str().to_owned(),
        target,
        requested,
    };
    let report = Report::new(asked, &lease, &ended, finished.as_ref(), output);
    let outcome = outcome(report, &ended, &argv, warnings)?;
    Ok(if interrupted {
        outcome.exit(Exit::Interrupted)
    } else {
        outcome
    })
}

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

fn admit(
    ctx: &Ctx,
    queue: &Queue,
    req: Request,
    wait: Wait,
    interrupt: &Interrupt,
) -> Result<Lease, Failure> {
    let (run, target) = (req.run.clone(), req.target.clone());
    let admitted = queue.admit_observed(req, wait, interrupt, &mut |verdict| {
        ctx.admission.observe(&run, &target, verdict)
    });
    admitted.map_err(|mut diagnostic| {
        if diagnostic.code.id == code::NEVER_FITS.id {
            diagnostic
                .notes
                .push("Reduce `--memory` or the requested minimum `--threads` to fit.".into());
        }
        diagnostic.into()
    })
}

/// Marks a finished log as fresh, so a sweep does not age it from the command's last write.
fn retain_log(path: &Path) {
    let _ = std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| file.set_modified(std::time::SystemTime::now()));
}

/// Starts the command under the lease, its output in `log` when there is one, and
/// waits for it; `None` when the run was cancelled before it started.
fn launch(
    lease: &mut Lease,
    limits: &fastgate_schedule::Limits,
    argv: &[OsString],
    log: Option<(std::fs::File, PathBuf)>,
    memory_wait: StartWait,
    interrupt: &Interrupt,
    duplicate: impl FnOnce(&fastgate_base::pipe::Writer) -> std::io::Result<fastgate_base::pipe::Writer>,
) -> Result<Option<Finished>, Failure> {
    let run = lease.run().clone();
    let failure = |e: std::io::Error| {
        Diagnostic::error(
            &code::QUEUE_IO,
            format!("output for run {run} could not be recorded: {e}"),
        )
    };
    let (captures, streams) = match log {
        Some((file, path)) => {
            let (capture, out, err) =
                capture::Capture::start(file, argv, duplicate).map_err(|e| {
                    Failure::from(Diagnostic::error(
                        &code::QUEUE_IO,
                        format!("{} could not capture output: {e}", path.display()),
                    ))
                })?;
            (vec![capture], Some((out, err)))
        }
        None if std::env::var_os(capture::INHERITED).is_some() => {
            let (captures, out, err) = capture::Capture::forward(argv).map_err(failure)?;
            (captures, Some((out, err)))
        }
        None => (Vec::new(), None),
    };
    let mut started = false;
    let finished = jobs::run(
        lease,
        limits,
        argv,
        memory_wait,
        interrupt,
        |cmd| {
            if let Some((out, err)) = streams {
                cmd.stdout(out).stderr(err).env(capture::INHERITED, "1");
            }
        },
        &mut started,
    );
    // A fault from before the start carries its own note about retirement.
    let finished = finished.map_err(|fault| match started && interrupt.requested() {
        true => (*fault).note("retirement was not proved").boxed(),
        false => fault,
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
fn warn(lease: &Lease, ended: &Ended, finished: Option<&Finished>) -> Vec<Diagnostic> {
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
    out.extend(finished.into_iter().flat_map(|f| f.warnings(0)));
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
            retirement_code(why),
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
