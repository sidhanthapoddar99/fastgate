//! Run the selected checks inside the queue's owned process tree.

use super::super::queue;
use super::pick::Pick;
use crate::frame::emit::Printed;
use crate::frame::spec::{Ctx, Failure, Outcome};
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_lint::{Control, Mode, run_jobs};
use fast_gate_process::process::capture::{MAX_OUTPUT, Session};
use fast_gate_queue::launch::{Interrupt, StartWait};
use fast_gate_queue::{
    Ask, Class, Ended, Finished, Launch, Lease, Priority, Queue, Request, RunId, Wait,
};
use std::fs::File;
use std::io::{Read, Seek};

const FIRST_MEMORY: u64 = 1 << 30;

pub(super) fn run(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
) -> Result<Outcome, Failure> {
    let (home, project) = crate::runview::home_and_project(loaded)?;
    let (queue, mut warnings) = queue::open_for(&home)?;
    warnings.extend(home.warnings().iter().cloned());
    let cap = queue::project::cap(&queue, loaded)?;
    match queue.enclosing()? {
        Some(lease) => {
            let ticket = &lease.record().ticket;
            if ticket.who.project != project.as_str() || ticket.who.worktree != loaded.root {
                return Err(fault("the enclosing lease belongs to a different checkout"));
            }
            if cap.threads.is_some_and(|n| lease.threads() > n)
                || cap.memory.is_some_and(|n| lease.memory() > n)
            {
                return Err(fault(
                    "the enclosing lease exceeds this project's current share",
                ));
            }
            Ok(check(reference, loaded, pick, &lease)?
                .diagnostics(loaded.warnings.iter().cloned())
                .diagnostics(warnings))
        }
        None if ctx.run_worker.is_some() => Err(fault("the lint worker has no verified lease")),
        None => {
            let request = Request {
                run: RunId::generate(),
                project: project.as_str().to_owned(),
                worktree: loaded.root.clone(),
                target: "lint".to_owned(),
                class: Class::Edit,
                priority: Priority::Normal,
                cap,
                ask: Ask {
                    threads_min: 1,
                    threads_max: u32::MAX,
                    memory: FIRST_MEMORY.min(cap.memory.unwrap_or(u64::MAX)),
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
            };
            start(ctx, reference, loaded, pick, &queue, request)
        }
    }
}

fn check(reference: &str, loaded: &Loaded, pick: &Pick, lease: &Lease) -> Result<Outcome, Failure> {
    let slice = lease.enclosing_slice()?;
    let session = Session::under(slice.as_deref(), |path| {
        lease.register_scratch(path).map_err(|d| d.cause)
    })
    .map_err(|error| fault(format!("the lint supervisor could not start: {error:?}")))?;
    let work_check = lease.work_check();
    let threads = lease.threads() as usize;
    let ctx = fast_gate_lint::Ctx {
        root: &loaded.root,
        project_files: &pick.files,
        tracked_files: &pick.tracked,
        mode: Mode::Check,
        threads,
        limit: fast_gate_config::DEFAULT_TIMEOUT,
        control: Control {
            session: Some(&session),
            before_child: Some(&work_check),
        },
    };
    let mut results = Vec::new();
    let mut skipped = Vec::new();
    for (picked, result) in pick
        .units
        .iter()
        .zip(run_jobs(&pick.jobs(loaded), ctx, threads))
    {
        match result {
            Some(result) => results.push(result),
            None => skipped.push(picked.name.clone()),
        }
    }
    let mut report = super::outcome(reference, loaded, pick, &results, &skipped);
    report = report
        .field("lease", lease.run().to_string())
        .field("threads", lease.threads())
        .field("memory_bytes", lease.memory());
    Ok(report)
}

fn start(
    ctx: &Ctx<'_>,
    reference: &str,
    loaded: &Loaded,
    pick: &Pick,
    queue: &Queue,
    mut request: Request,
) -> Result<Outcome, Failure> {
    let warnings = queue.fit_estimate(&mut request).map_err(queue_fault)?;
    let mut lease = queue
        .admit(request, Wait::yes(), &mut |_| {})
        .map_err(queue_fault)?;
    let mut stdout = report_file()?;
    let mut stderr = report_file()?;
    let out = stdout.try_clone().map_err(report_fault)?;
    let err = stderr.try_clone().map_err(report_fault)?;
    let args = crate::frame::worker_args(&[pick.seal(loaded)?]).map_err(report_fault)?;
    let wait = pick
        .jobs(loaded)
        .iter()
        .map(|job| job.limit)
        .min()
        .unwrap_or(fast_gate_config::DEFAULT_TIMEOUT);
    let interrupt = Interrupt::catch().map_err(report_fault)?;
    let Launch::Started(started) =
        lease.launch_with_memory_wait(&args, StartWait::For(wait), |cmd| {
            cmd.stdout(out).stderr(err);
        })?
    else {
        return Err(
            Diagnostic::error(&code::CANCELLED, "lint was cancelled before it started").into(),
        );
    };
    let finished = started.wait_observed(&interrupt, |_| {})?;
    let exit = worker_exit(finished, interrupt.requested())?;
    let printed = Printed {
        exit,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
    };
    relay(
        ctx.json,
        reference,
        &pick.base,
        printed,
        warnings.as_slice(),
    )
    .map(Outcome::supervised)
}

fn worker_exit(finished: Finished, interrupted: bool) -> Result<u8, Failure> {
    match finished.ended {
        Ended::Exited(status) if finished.left == 0 && !interrupted => status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .filter(|n| *n <= 3)
            .ok_or_else(|| fault(format!("the lint worker ended with {status}"))),
        Ended::Exited(_) if !interrupted => Err(fault(
            "the lint worker left processes that had to be stopped",
        )),
        Ended::Exited(_) | Ended::Cancelled(_) => {
            Err(Diagnostic::error(&code::CANCELLED, "lint was cancelled").into())
        }
        Ended::NotRun(why) => Err(fault(why)),
        Ended::Retired(why) => Err(Diagnostic::error(&code::FLOOR_BROKEN, why).into()),
    }
}

fn relay(
    json: bool,
    reference: &str,
    base: &str,
    mut printed: Printed,
    warnings: &[Diagnostic],
) -> Result<Printed, Failure> {
    if !json {
        let header = format!("lint changes from {reference} ({base})\n");
        if !printed.stdout.starts_with(&header) {
            return Err(fault(
                "the lint worker supplied no report for the admitted base",
            ));
        }
        printed
            .stderr
            .extend(warnings.iter().map(fast_gate_diag::render::text));
        return Ok(printed);
    }
    let mut doc: serde_json::Value = serde_json::from_str(&printed.stdout).map_err(report_fault)?;
    if doc["command"] != "lint"
        || doc["base_ref"] != reference
        || doc["base"] != base
        || doc["exit_code"] != printed.exit
        || doc["ok"] != (printed.exit == 0)
        || !printed.stderr.is_empty()
    {
        return Err(fault(
            "the lint worker's report contradicts the admitted base or the exit",
        ));
    }
    if !warnings.is_empty() {
        let diagnostics = doc["diagnostics"]
            .as_array_mut()
            .ok_or_else(|| fault("the lint worker's report has no diagnostics"))?;
        for warning in warnings {
            diagnostics.push(
                serde_json::to_value(fast_gate_diag::render::json(warning))
                    .map_err(report_fault)?,
            );
        }
        printed.stdout = serde_json::to_string_pretty(&doc).map_err(report_fault)? + "\n";
    }
    Ok(printed)
}

fn report_file() -> Result<File, Failure> {
    rustix::fs::memfd_create(c"fast-gate-lint-report", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(report_fault)
}

fn read(file: &mut File) -> Result<String, Failure> {
    file.rewind().map_err(report_fault)?;
    let mut contents = String::new();
    file.take((MAX_OUTPUT + 1) as u64)
        .read_to_string(&mut contents)
        .map_err(report_fault)?;
    if contents.len() > MAX_OUTPUT {
        return Err(fault("the lint worker's report exceeds the output limit"));
    }
    Ok(contents)
}

fn queue_fault(d: Box<Diagnostic>) -> Failure {
    if d.exit_code() == 3 {
        d.into()
    } else {
        fault(d.cause)
    }
}

fn report_fault(error: impl std::fmt::Display) -> Failure {
    fault(format!("could not relay the lint worker's report: {error}"))
}

fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&code::COMMAND_NOT_RUN, why).into()
}
