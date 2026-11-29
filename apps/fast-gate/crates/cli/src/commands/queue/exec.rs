//! `fast-gate queue exec -- <command>`: run a command under a lease. It waits its turn, runs with
//! the lease's width in the variables its tools read, is measured in a systemd scope of its own,
//! and its lease lasts until every process it started has exited.

use super::open;
use super::project::{Project, project};
use super::show::duration;
use crate::frame::spec::{Ctx, Failure, Outcome};
use clap::{Arg, ArgAction, ArgMatches, Command};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::history::Measured;
use fast_gate_queue::scope::{self, Slice};
use fast_gate_queue::{Ask, Class, Lease, Priority, Queue, Request, RunId, Wait, bytes};
use serde::Serialize;
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Stdio};
use std::time::Instant;

pub fn command() -> Command {
    Command::new("exec")
        .about("Run a command under a lease: wait for its share of the machine, then run it")
        .long_about(
            "Wait in the machine queue until the threads and memory asked for fit beside every \
             other fast-gate run and the reserve, then run the command with the lease's width in \
             CARGO_BUILD_JOBS, NEXTEST_TEST_THREADS, CMAKE_BUILD_PARALLEL_LEVEL and \
             CTEST_PARALLEL_LEVEL. The lease lasts until every process the command started has \
             exited. The command runs in a systemd user scope, which measures its peak memory and \
             CPU time for the next estimate. The project is the one around the current folder.",
        )
        .arg(Arg::new("threads").long("threads").value_name("N|MIN-MAX").default_value("1")
            .help("Threads to ask for: a count, or a range to take as many as fit"))
        .arg(Arg::new("memory").long("memory").value_name("SIZE")
            .help("Memory to ask for, such as 4GiB [default: the target's recent peak with a quarter more, else 1GiB per thread]"))
        .arg(Arg::new("target").long("target").value_name("NAME").default_value("exec")
            .help("What the command checks, as `queue` shows it; its measured peaks set the next estimate"))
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
    exit_code: Option<i32>,
    signal: Option<i32>,
    /// The peak and CPU time the scope measured, or `None` when it could not be measured.
    measured: Option<Measured>,
}

pub fn run(ctx: &Ctx, m: &ArgMatches) -> Result<Outcome, Failure> {
    let (home, queue, mut warnings) = open()?;
    let project = project(&queue, &home, &mut warnings)?;
    let request = request(&queue, &project, m)?;
    let wait = if m.get_flag("no-wait") { Wait::No } else { Wait::yes() };
    let (target, class, priority) = (request.target.clone(), request.class, request.priority);
    let mut lease = queue.admit(request, wait, &mut |_| {})?;
    let argv: Vec<OsString> = m.get_many::<OsString>("command").into_iter().flatten().cloned().collect();
    let ran = run_child(ctx, &queue, &mut lease, &argv)?;
    if let Some(measured) = ran.measured {
        queue.store.record_run(&project.id, &target, measured)?;
    } else if let Some(why) = &ran.why_unmeasured {
        warnings.push(Diagnostic::warning(&code::NOT_MEASURED, format!("run {}: {why}", lease.run())));
    }
    let report = Report {
        run: lease.run().clone(),
        project: project.id,
        target,
        class,
        priority,
        threads: lease.threads(),
        memory: lease.memory(),
        waited_ms: lease.waited().as_millis() as u64,
        wall_ms: ran.wall_ms,
        exit_code: ran.status.code(),
        signal: ran.status.signal(),
        measured: ran.measured,
    };
    outcome(report, &argv, warnings)
}

/// The request the flags and the project make.
fn request(queue: &Queue, project: &Project, m: &ArgMatches) -> Result<Request, Failure> {
    let (min, max) = threads(m.get_one::<String>("threads").map_or("1", String::as_str))?;
    let target = m.get_one::<String>("target").cloned().unwrap_or_else(|| "exec".into());
    let memory = match m.get_one::<String>("memory") {
        Some(text) => memory(text)?,
        None => queue
            .store
            .estimate(&project.id, &target)
            .map_or(u64::from(max) << 30, |e| e.memory),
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
        class: if m.get_flag("edit") { Class::Edit } else { Class::Suite },
        priority: if m.get_flag("landing") { Priority::Landing } else { Priority::Normal },
        ask: Ask {
            threads_min: min,
            threads_max: max,
            memory,
            slots: Default::default(),
            locks: Default::default(),
        },
        cap: project.cap,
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

/// How the command ran.
struct Ran {
    status: ExitStatus,
    wall_ms: u64,
    measured: Option<Measured>,
    /// Why a run that should have been measured was not; `None` for a run inside another run's
    /// lease, which the outer run measures.
    why_unmeasured: Option<String>,
}

/// Runs `argv` under `lease`: in a scope of its own when this user has a systemd user manager,
/// else as it is. Its standard output goes to stderr under `--json`, so stdout keeps one document.
/// A run inside another run's lease runs as it is: the outer run's scope already measures it, and
/// its slice is the outer run's, which only the outer run may stop.
fn run_child(
    ctx: &Ctx,
    queue: &Queue,
    lease: &mut Lease,
    argv: &[OsString],
) -> Result<Ran, Failure> {
    let started = Instant::now();
    let slice = Slice::for_run(lease.run());
    if !lease.is_inherited() && scope::available() {
        // Named by the slice, unique on the machine, in this user's own queue folder: a file
        // another run could remove would make this one run its command a second time.
        let ready = queue.store.root().join(format!(".ready-{}", slice.name));
        lease.set_cgroup(&slice.dir())?;
        // Outside the lease, so a cancel never takes `systemctl` for the run's command. A run
        // whose weight systemd refuses still runs, at the default weight.
        let weight = scope::weight(lease.record().ticket.who.class);
        lease.outside(|| slice.weigh(weight))?;
        let status = spawn(ctx, queue, lease, slice.wrap(argv, &ready))?;
        let ran_in_scope = std::fs::remove_file(&ready).is_ok();
        let used = scope::usage(&slice.dir());
        slice.stop();
        if ran_in_scope {
            let wall_ms = started.elapsed().as_millis() as u64;
            let measured = used.and_then(|u| u.peak.map(|peak| Measured {
                at_ms: fast_gate_queue::model::now_ms(),
                peak,
                cpu_usec: u.cpu_usec,
                wall_ms,
            }));
            let why = Some("the scope's cgroup could not be read".to_owned());
            return Ok(Ran { status, wall_ms, measured, why_unmeasured: why });
        }
    }
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    let status = spawn(ctx, queue, lease, cmd)?;
    Ok(Ran {
        status,
        wall_ms: started.elapsed().as_millis() as u64,
        measured: None,
        why_unmeasured: (!lease.is_inherited())
            .then(|| "no systemd user scope could be made, so the run was not measured".into()),
    })
}

/// Starts `cmd` and waits for it. A cancel placed before the fork found no command to end, so the
/// mark is checked once the command holds the lease, and the command is ended here.
fn spawn(
    ctx: &Ctx,
    queue: &Queue,
    lease: &Lease,
    mut cmd: std::process::Command,
) -> Result<ExitStatus, Failure> {
    cmd.envs(lease.env());
    if ctx.json {
        use std::os::fd::AsFd;
        let err = std::io::stderr().as_fd().try_clone_to_owned();
        cmd.stdout(err.map(Stdio::from).unwrap_or_else(|_| Stdio::null()));
    }
    let program = cmd.get_program().to_string_lossy().into_owned();
    let not_run = |e: std::io::Error| -> Failure {
        Diagnostic::error(&code::COMMAND_NOT_RUN, format!("`{program}` could not be started: {e}")).into()
    };
    let mut child = cmd.spawn().map_err(&not_run)?;
    if queue.store.is_cancelled(lease.run()) {
        fast_gate_queue::machine::procs::terminate(&[child.id()])?;
    }
    child.wait().map_err(not_run)
}

fn outcome(r: Report, argv: &[OsString], warnings: Vec<Diagnostic>) -> Result<Outcome, Failure> {
    let shown = argv.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");
    let peak = r.measured.map(|m| format!(", peak {}", bytes(m.peak))).unwrap_or_default();
    let ended = match (r.exit_code, r.signal) {
        (Some(c), _) => format!("exited {c}"),
        (None, Some(s)) => format!("was ended by signal {s}"),
        (None, None) => "ended".to_owned(),
    };
    let text = format!(
        "run {} ran `{shown}` with {} threads and {} after waiting {}: {ended} in {}{peak}\n",
        r.run,
        r.threads,
        bytes(r.memory),
        duration(r.waited_ms),
        duration(r.wall_ms)
    );
    let mut out = Outcome::new().text(text).diagnostics(warnings);
    out = match (r.exit_code, r.signal) {
        (Some(0), _) => out,
        (Some(c), _) => out.diagnostic(Diagnostic::error(&code::COMMAND_FAILED, format!("`{shown}` exited {c}"))),
        (None, s) => out.diagnostic(Diagnostic::error(&code::COMMAND_NOT_RUN, format!("`{shown}` was ended by signal {}", s.unwrap_or(0)))),
    };
    Ok(out.field("exec", &r).next("fast-gate queue"))
}
