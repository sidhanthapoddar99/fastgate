//! Launch the same CLI inside a portable queue allocation and publish only its settled result.

use crate::frame::{
    self, WorkerPlan,
    emit::Printed,
    spec::{Ctx, Failure, Outcome},
};
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_queue::{
    Ask, Cap, Class, Ended, Lease, Priority, Queue, Request, RunId, Wait, launch::Interrupt,
};
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Loaded, session_environment};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::time::{Duration, Instant};

const SCRATCH_ENV: &str = "_FASTGATE_PORTABLE_SCRATCH";

pub(super) fn fault(cause: impl std::fmt::Display) -> Failure {
    Diagnostic::error(&CANNOT_START, cause.to_string()).into()
}

pub(super) fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3600)
}

pub(super) fn request(
    queue: &Queue,
    loaded: &Loaded,
    project: &ProjectId,
    target: &str,
    cap: Cap,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Request, Failure> {
    let (project_cap, checkout_cap) = super::queue::project::caps(queue, loaded, warnings)?;
    let checkout_cap = checkout_cap.strictest(cap);
    let available = queue.limits.budget(&queue.machine()?)?;
    let ceiling = project_cap.strictest(checkout_cap).resolved(&available);
    let guessed = available.memory.min(4 << 30);
    let mut request = Request {
        run: RunId::generate(),
        project: project.as_str().into(),
        worktree: super::queue::project::checkout_root(loaded)?,
        target: target.into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: ceiling.threads.unwrap_or(available.threads).max(1),
            memory: ceiling.memory.unwrap_or(guessed).min(available.memory),
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: project_cap,
        expected_ms: None,
        memory_estimate: None,
        checkout_cap,
    };
    if ceiling.memory.is_none() {
        warnings.extend(queue.fit_default_memory(&mut request)?);
    }
    Ok(request)
}

pub(super) fn verify(
    queue: &Queue,
    request: &Request,
    loaded: &Loaded,
    scopes: Option<&BTreeMap<String, fastgate_workspace::config::RustScope>>,
) -> Result<Lease, Failure> {
    let key = std::env::var(fastgate_queue::LEASE_ENV)
        .map_err(|_| fault("the worker has no queue lease"))?;
    let run = RunId::new(&key)?;
    let lease = queue.verify_worker(&run, Instant::now() + Duration::from_secs(10))?;
    let who = &lease.record().ticket.who;
    if who.project != request.project
        || who.worktree != request.worktree
        || who.target != request.target
    {
        return Err(fault("the admitted worker's worktree or target changed"));
    }
    recipe(loaded, queue, scopes)
        .verify_report()
        .map_err(fault)?;
    Ok(lease)
}

fn recipe(
    loaded: &Loaded,
    queue: &Queue,
    scopes: Option<&BTreeMap<String, fastgate_workspace::config::RustScope>>,
) -> frame::worker::Recipe {
    frame::worker::Recipe::new(loaded, &queue.limits, scopes.unwrap_or(&BTreeMap::new()))
}

pub(super) struct Capture {
    pub(super) stdout: File,
    stderr: File,
    pub(super) exit: u8,
}

pub(super) fn supervise(
    ctx: &Ctx<'_>,
    queue: &Queue,
    mut request: Request,
    loaded: &Loaded,
    plan: WorkerPlan,
    scopes: Option<&BTreeMap<String, fastgate_workspace::config::RustScope>>,
) -> Result<Capture, Failure> {
    let history_key = format!(
        "{}:{}-{}:{}",
        request.target,
        std::env::consts::ARCH,
        std::env::consts::OS,
        request.ask.threads_max,
    );
    let history = queue
        .store
        .workload_history(&request.project, &history_key, request.class);
    if let Ok(history) = &history
        && let Some(estimate) = history.estimate()
    {
        estimate.apply(&mut request, 0);
    }
    let interrupt = Interrupt::catch().map_err(fault)?;
    let run = request.run.clone();
    let target = request.target.clone();
    let mut lease = queue.admit_observed(
        request,
        Wait::Until(deadline()),
        &interrupt,
        &mut |verdict| {
            ctx.admission.observe(&run, &target, verdict);
        },
    )?;
    let stdout = tempfile::tempfile().map_err(fault)?;
    let stderr = tempfile::tempfile().map_err(fault)?;
    recipe(loaded, queue, scopes)
        .prepare_report(&stdout)
        .map_err(fault)?;
    let argv = frame::worker_args(&plan).map_err(fault)?;
    let (exe, args) = argv.split_first().expect("worker has an executable");
    let mut command = std::process::Command::new(exe);
    command
        .args(crate::commands::gate::handoff_args())
        .args(args)
        .stdout(stdout.try_clone().map_err(fault)?)
        .stderr(stderr.try_clone().map_err(fault)?);
    for (name, _) in std::env::vars_os() {
        if session_environment::strips(&name, &loaded.config.strip_session_env) {
            command.env_remove(name);
        }
    }
    let scratch = tempfile::Builder::new()
        .prefix("fastgate-worker-")
        .tempdir()
        .map_err(fault)?;
    command.env(SCRATCH_ENV, scratch.path());
    let finished = lease
        .launch_command(&mut command, &interrupt)
        .and_then(|started| started.wait_observed(&interrupt, execution_deadline(loaded)));
    let finished = match finished {
        Ok(finished) => finished,
        Err(error) => {
            let kept = scratch.keep();
            return Err(Failure(vec![error.note(format!(
                "private worker scratch was retained at {}",
                kept.display()
            ))]));
        }
    };
    if let Ok(history) = history
        && let Some(sample) = fastgate_queue::history::MeasuredRun::exited(&finished)
        && let Err(error) = history.record_pass(sample)
    {
        crate::frame::emit::write_diagnostic(&Diagnostic::warning(
            &fastgate_diag::codes::queue::NOT_MEASURED,
            error.cause,
        ));
    }
    let exit = match finished.ended {
        Ended::Exited(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .ok_or_else(|| fault("the worker did not supply an exit code"))?,
        Ended::Cancelled(_) => 130,
        Ended::Retired(why) | Ended::NotRun(why) => return Err(fault(why)),
    };
    Ok(Capture {
        stdout,
        stderr,
        exit,
    })
}

pub(super) fn scratch(
    home: &fastgate_store::Home,
    run: &str,
    warnings: &mut Vec<Diagnostic>,
) -> Result<fastgate_run::folder::Scratch, Failure> {
    let path = std::env::var_os(SCRATCH_ENV)
        .map(std::path::PathBuf::from)
        .ok_or_else(|| fault("the verified worker has no private scratch directory"))?;
    Ok(fastgate_run::folder::Scratch::start_in(
        home.root(),
        &path,
        run,
        warnings,
    )?)
}

pub(super) fn relay(capture: Capture, ctx: &Ctx<'_>) -> Result<Outcome, Failure> {
    if capture.exit == 130 {
        return Ok(Outcome::new()
            .exit(crate::frame::spec::Exit::Interrupted)
            .diagnostic(Diagnostic::error(
                &fastgate_diag::codes::queue::CANCELLED,
                "the admitted worker was interrupted",
            )));
    }
    let mut out = String::new();
    let mut err = String::new();
    let limit = 8 << 20;
    read_limited(capture.stdout, limit, &mut out).map_err(fault)?;
    read_limited(capture.stderr, limit, &mut err).map_err(fault)?;
    if ctx.json {
        let doc: serde_json::Value = serde_json::from_str(&out).map_err(fault)?;
        if doc["exit_code"].as_u64() != Some(u64::from(capture.exit)) {
            return Err(fault("the admitted worker exit and report did not agree"));
        }
    }
    Ok(Outcome::supervised(Printed {
        run_document: None,
        stdout: out,
        stderr: err,
        exit: capture.exit,
        signal: None,
    }))
}

fn execution_deadline(loaded: &Loaded) -> Option<Instant> {
    let config = &loaded.config;
    let budgets = config
        .runs
        .values()
        .map(|run| run.timeout)
        .chain(config.steps.values().map(|step| step.timeout));
    let overhead = fastgate_workspace::config::DEFAULT_TIMEOUT.saturating_mul(
        u32::try_from(config.checks.len())
            .unwrap_or(u32::MAX)
            .saturating_add(1),
    );
    let budget = budgets.fold(overhead, Duration::saturating_add);
    Instant::now().checked_add(budget)
}

fn read_limited(mut file: File, limit: u64, text: &mut String) -> io::Result<()> {
    file.rewind()?;
    let bytes = file.take(limit + 1).read_to_string(text)? as u64;
    if bytes > limit {
        return Err(io::Error::other(
            "the admitted worker's output exceeded its limit",
        ));
    }
    Ok(())
}
