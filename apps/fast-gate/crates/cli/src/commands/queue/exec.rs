//! `fast-gate queue exec -- <command>`: run a command under a lease. It waits its turn, runs with
//! the lease's width in the variables its tools read, in a systemd scope of its own, and its lease
//! lasts until every process it started has exited. Its memory is shown, never used as a later
//! ask: a command may move its work out of the scope, so only runs fast-gate starts itself teach
//! the queue their peaks.

#[path = "capture.rs"]
mod capture;

use super::open;
use super::project::{Project, project};
use super::show::duration;
use crate::commands::load_args::config_file_arg;
use crate::frame::spec::{Ctx, Exit, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::history::Measured;
use fast_gate_queue::launch::{Interrupt, StartWait};
use fast_gate_queue::{Ask, Class, Ended, Finished, Launch, Priority, Request, RunId, bytes};
use serde::Serialize;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;

pub fn command() -> Command {
    Command::new("exec")
        .about("Run a command under a lease: wait for its share of the machine, then run it")
        .long_about(
            "Wait in the machine queue until the threads and memory asked for fit beside every \
             other fast-gate run and the reserve, then run the command with the lease's width in \
             CARGO_BUILD_JOBS, NEXTEST_TEST_THREADS, CMAKE_BUILD_PARALLEL_LEVEL and \
             CTEST_PARALLEL_LEVEL. The lease lasts until every process the command started has \
             exited. Admission waits up to one hour. The command runs in a systemd user scope with swap off; processes it leaves \
             behind are stopped a few seconds after it exits. A foreground interrupt requests \
             retirement and exits 130. Under --json its output goes to a log file the report names. The project is the one around the current folder.",
        )
        .arg(config_file_arg())
        .arg(Arg::new("threads").long("threads").value_name("N|MIN-MAX").default_value("1")
            .help("Threads to ask for: a count, or a range to take as many as fit"))
        .arg(Arg::new("memory").long("memory").value_name("SIZE")
            .help("Memory to ask for, such as 4GiB [default: 1GiB per thread]"))
        .arg(Arg::new("target").long("target").value_name("NAME").default_value("exec")
            .help("What the command checks, as `queue` shows it"))
        .arg(Arg::new("edit").long("edit").action(ArgAction::SetTrue)
            .help("An edit-loop run, a single test or a filter: it goes ahead of suites and may use the edit lane"))
        .arg(Arg::new("landing").long("landing").action(ArgAction::SetTrue)
            .help("A landing gate: it goes ahead of every other waiting run"))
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
    waited_ms: u64,
    wall_ms: u64,
    /// `exited`, `cancelled` or `not-run`.
    ended: &'static str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    /// What the run's scope measured, shown only; `None` when it was not measured.
    measured: Option<Measured>,
    tmpfs: Option<fast_gate_queue::launch::TempUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handoff_wait: Option<fast_gate_queue::launch::HandoffWait>,
    /// Processes left in the run's slice after the command exited, which were stopped.
    left: usize,
    /// Under `--json`, the file that holds the command's output.
    output: Option<PathBuf>,
}

pub fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (home, mut queue, mut warnings) = open()?;
    let project = project(&queue, m, &mut warnings)?;
    let request = request(&project, m)?;
    let cwd = std::env::current_dir().map_err(|error| {
        Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("the current directory is unreadable: {error}"),
        )
    })?;
    queue
        .disk_paths
        .extend(fast_gate_run::builds::output_env(&cwd, |_| None));
    queue.disk_paths.push(cwd);
    let (wait, memory_wait) =
        queue.prepare_exec(m.get_flag("no-wait"), fast_gate_config::DEFAULT_TIMEOUT)?;
    let _pressure = fast_gate_queue::pressure::record(&queue, &home);
    let (target, class, priority) = (request.target.clone(), request.class, request.priority);
    let run = request.run.clone();
    let mut lease = queue
        .admit(request, wait, &mut |verdict| {
            ctx.admission.observe(&run, &target, verdict);
        })
        .map_err(|mut diagnostic| {
            if diagnostic.code.id == code::NEVER_FITS.id {
                diagnostic
                    .notes
                    .push("Reduce `--memory` or the requested minimum `--threads` to fit.".into());
            }
            diagnostic
        })?;
    let argv: Vec<OsString> = m
        .get_many::<OsString>("command")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let output = ctx.json.then(|| queue.store.output_path(lease.run()));
    let interrupt = Interrupt::catch().map_err(|error| {
        Diagnostic::error(
            &code::COMMAND_NOT_RUN,
            format!("could not watch for a foreground interrupt: {error}"),
        )
    })?;
    let mut log_created = false;
    let finished = output
        .as_deref()
        .map(|path| {
            log_file(path).map(|log| {
                log_created = true;
                (path, log)
            })
        })
        .transpose()
        .and_then(|log| {
            launch(
                &mut lease,
                &argv,
                log,
                memory_wait,
                &interrupt,
                std::os::unix::net::UnixStream::try_clone,
            )
        });
    let interrupted = interrupt.requested();
    let output = output.filter(|_| log_created);
    // The log is kept for a week from now, when its run is known to have ended.
    if let Some(path) = &output {
        let _ = std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
    let finished = match finished {
        Err(fault) if interrupted => {
            let mut report = Outcome::new()
                .exit(Exit::Interrupted)
                .diagnostics(warnings)
                .diagnostics(fault.0);
            let mut stopped = Diagnostic::error(
                &code::CANCELLED,
                format!("run {} was interrupted", lease.run()),
            );
            if let Some(path) = output {
                stopped = stopped.note(format!("captured output is in {}", path.display()));
                report = report.field("output", &path);
            }
            return Ok(report.diagnostic(stopped));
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
        class,
        priority,
        threads: lease.threads(),
        memory: lease.memory(),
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

/// Starts the command under the lease, its output in the log at `output` when one is named, and
/// waits for it; `None` when the run was cancelled before it started.
fn launch(
    lease: &mut fast_gate_queue::Lease,
    argv: &[OsString],
    output: Option<(&std::path::Path, std::fs::File)>,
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
        Some((path, file)) => {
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
fn warn(
    lease: &fast_gate_queue::Lease,
    ended: &Ended,
    finished: Option<&Finished>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let unmeasured = finished.and_then(|f| f.unmeasured.as_deref());
    if !lease.is_inherited() && unmeasured == Some(fast_gate_queue::launch::FALLBACK_WARNING) {
        let why = format!(
            "run {}: {}",
            lease.run(),
            fast_gate_queue::launch::FALLBACK_WARNING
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

/// The file a `--json` run's output goes to, new.
fn log_file(path: &std::path::Path) -> Result<std::fs::File, Failure> {
    std::fs::File::options()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| {
            Diagnostic::error(
                &code::QUEUE_IO,
                format!("{} could not be created: {e}", path.display()),
            )
            .into()
        })
}

/// The request the flags and the project make.
fn request(project: &Project, m: &ArgMatches) -> Result<Request, Failure> {
    let (min, max) = threads(m.get_one::<String>("threads").map_or("1", String::as_str))?;
    let target = m
        .get_one::<String>("target")
        .cloned()
        .unwrap_or_else(|| "exec".into());
    let memory = match m.get_one::<String>("memory") {
        Some(text) => memory(text)?,
        None => u64::from(max) << 30,
    };
    let run = match m.get_one::<String>("run") {
        Some(id) => RunId::new(id)?,
        None => RunId::generate(),
    };
    Ok(Request {
        run,
        project: project.id.clone(),
        worktree: project.root.clone(),
        target,
        class: if m.get_flag("edit") {
            Class::Edit
        } else {
            Class::Suite
        },
        priority: if m.get_flag("landing") {
            Priority::Landing
        } else {
            Priority::Normal
        },
        ask: Ask {
            threads_min: min,
            threads_max: max,
            memory,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: project.cap,
        checkout_cap: project.checkout_cap,
    })
}

/// `N` or `MIN-MAX`, each at least 1.
fn threads(text: &str) -> Result<(u32, u32), Failure> {
    let (a, b) = text.split_once('-').unwrap_or((text, text));
    match (a.parse::<u32>(), b.parse::<u32>()) {
        (Ok(min), Ok(max)) if min >= 1 && max >= min => Ok((min, max)),
        _ => Err(Diagnostic::error(
            &fast_gate_diag::codes::cli::USAGE,
            format!("`--threads {text}`: write a count such as `4`, or a range such as `2-8`"),
        )
        .into()),
    }
}

fn memory(text: &str) -> Result<u64, Failure> {
    use fast_gate_config::amount::{Amount, Unit, parse};
    match parse(text, Unit::Memory) {
        Ok(Amount::Count(n)) if n > 0 => Ok(n),
        _ => Err(Diagnostic::error(
            &code::BAD_AMOUNT,
            format!("`--memory {text}`: write a size above zero, such as `4GiB` or `512MiB`"),
        )
        .into()),
    }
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
        // A command's own exit 3 says it could not run, as fast-gate's does.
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
    Ok(out.field("exec", &r).next("fast-gate queue"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_queue::{Limits, Probe, Queue, Store, Wait, machine::Machine, model::Amount};

    #[test]
    fn the_command_never_starts_when_json_log_duplication_fails() {
        let dir = tempfile::tempdir().expect("working folder");
        let mut queue = Queue::new(
            Store::at(&dir.path().join("queue")).expect("queue"),
            Limits {
                reserve_cpu: Amount::Count(0),
                reserve_memory: Some(Amount::Count(0)),
                memory_floor: Amount::Count(1),
                disk_floor: Amount::Count(0),
                sweep_all_incremental: false,
                edit_lane: 0,
                starve_after: std::time::Duration::from_secs(600),
            },
        );
        queue.scopes = false;
        queue.probe = Probe::Fixed(Machine::fixed(4, 8 << 30, 8 << 30));
        let mut lease = queue
            .admit(
                Request {
                    run: RunId::new("io-error").expect("id"),
                    project: "p".into(),
                    worktree: dir.path().into(),
                    target: "t".into(),
                    class: Class::Suite,
                    priority: Priority::Normal,
                    ask: Ask {
                        threads_min: 1,
                        threads_max: 1,
                        memory: 1 << 20,
                        temp: None,
                        slots: Default::default(),
                        locks: Default::default(),
                        alone: false,
                    },
                    cap: Default::default(),
                    checkout_cap: Default::default(),
                },
                Wait::No,
                &mut |_| {},
            )
            .expect("admitted");
        let marker = dir.path().join("ran");
        let argv = ["touch".into(), marker.clone().into_os_string()];
        let path = dir.path().join("out");
        let d = launch(
            &mut lease,
            &argv,
            Some((&path, log_file(&path).expect("fixture log"))),
            StartWait::No,
            &Interrupt::catch().expect("foreground signal handler"),
            |_| Err(std::io::Error::other("duplicate descriptor failed")),
        )
        .expect_err("log duplication must fail before spawn");
        assert_eq!(d.0[0].code.id, code::QUEUE_IO.id);
        assert!(d.0[0].cause.contains("duplicate descriptor failed"));
        let record = queue
            .store
            .launch_record(lease.run())
            .expect("record")
            .expect("lease");
        assert_eq!(record.stage, fast_gate_queue::store::Stage::Admitted);
        assert!(!marker.exists());
    }
}
