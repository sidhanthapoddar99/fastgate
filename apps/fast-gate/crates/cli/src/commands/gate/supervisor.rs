//! Admit, supervise, and settle one ladder worker.

use super::{
    capture::{self, Captured},
    plan::{Inputs, Mode},
    report::{Report, Row, Status},
};
use crate::commands::{
    check,
    native_check::{self, Kind},
    queue, run,
};
use crate::frame::spec::{Ctx, Failure, Outcome};
use crate::runview::{self, EmptyPlan, Picked};
use clap::ArgMatches;
use fast_gate_diag::{Diagnostic, codes};
use fast_gate_home::{Home, ProjectId};
use fast_gate_queue::{
    Ended, Launch, Lease, Queue, RunId, Wait,
    launch::{Interrupt, StartWait},
};
use std::{
    fs::File,
    time::{Duration, Instant},
};

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let inputs = Inputs::load(args, mode)?;
    let tests = inputs.tests(mode);
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let home = Home::open(&fast_gate_home::locate()?)?;
    let project = runview::project_id_with(&inputs.loaded, || Ok(inputs.repo.common_dir()?))?;
    let (mut queue, warnings) = queue::open_for(&home)?;
    if !queue.scopes || !fast_gate_queue::scope::available() {
        return Err(fault("the ladder needs a user systemd scope"));
    }
    let seal = inputs.seal(tests.as_ref().ok())?;
    if let Some(worker) = &ctx.run_worker {
        let lease = queue
            .enclosing_for_run(true)?
            .ok_or_else(|| fault("the gate worker has no verified lease"))?;
        verify_worker(&inputs, &project, &queue, &lease, worker, &seal)?;
        report.lease = Some(lease.run().to_string());
        let work = Work {
            ctx,
            args,
            mode,
            inputs: &inputs,
            home: &home,
            project: &project,
            queue,
            lease: &lease,
        };
        work.ladder(tests, report)?;
        return Ok(warnings);
    }
    if queue.enclosing_for_run(false)?.is_some() || queue.child_memory_budget().is_some() {
        return Err(fault("a gate needs its own machine admission"));
    }
    start(
        ctx,
        &inputs,
        &project,
        queue,
        tests.as_ref().ok(),
        seal,
        report,
        warnings,
    )
}

fn verify_worker(
    inputs: &Inputs,
    project: &ProjectId,
    queue: &Queue,
    lease: &Lease,
    worker: &crate::frame::WorkerPlan,
    seal: &str,
) -> Result<(), Failure> {
    let (cap, checkout) = queue::project::caps(queue, &inputs.loaded, &mut Vec::new())?;
    lease.verify_share(project.as_str(), &inputs.repo.top, cap, checkout)?;
    if lease.record().ticket.who.target != "gate"
        || !worker.matches(&[seal.to_owned()])
        || worker.target().is_some()
    {
        return Err(fault("the gate plan changed while waiting for its lease"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn start(
    ctx: &Ctx<'_>,
    inputs: &Inputs,
    project: &ProjectId,
    mut queue: Queue,
    tests: Option<&Picked>,
    seal: String,
    report: &mut Report,
    mut warnings: Vec<Diagnostic>,
) -> Result<Vec<Diagnostic>, Failure> {
    let _lock = run::ordinary_cache::checkout_lock(&inputs.repo.git_dir, true)
        .map_err(|error| fault(format!("the gate could not lock the checkout ({error})")))?;
    let empty = runview::named(&inputs.loaded, &[])?;
    let picked = tests.unwrap_or(&empty);
    queue
        .disk_paths
        .extend(run::disk_outputs(&inputs.loaded, &picked.targets)?);
    let id = RunId::generate();
    let request = run::gate_request(&queue, &inputs.loaded, project, picked, &id, &mut warnings)?;
    let timeout = fast_gate_run::session::start_budget(&inputs.loaded.config, &picked.targets);
    let interrupt = Interrupt::catch().map_err(io_fault)?;
    let admitted = queue.admit_observed(
        request,
        Wait::Until(StartWait::deadline_after(timeout)?),
        &interrupt,
        &mut |verdict| {
            ctx.admission.observe_in(&queue, &id, "gate", verdict);
        },
    );
    if interrupt.requested() {
        report.interrupted();
        return Ok(warnings);
    }
    let mut lease = admitted?;
    report.lease = Some(id.to_string());
    let capture = rustix::fs::memfd_create(c"fast-gate-ladder", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(io_fault)?;
    let writer = capture.try_clone().map_err(io_fault)?;
    let argv = crate::frame::worker_args(&[seal]).map_err(io_fault)?;
    let launched = lease
        .launch_observed(&argv, StartWait::For(timeout), &interrupt, |command| {
            command.stdout(writer).stderr(std::process::Stdio::null());
        })
        .and_then(|launch| match launch {
            Launch::Started(started) => started.wait_observed(&interrupt, |_| {}).map(Some),
            Launch::Cancelled => Ok(None),
        });
    settle(report, capture, launched, &interrupt)?;
    Ok(warnings)
}

fn settle(
    report: &mut Report,
    capture: File,
    launched: fast_gate_diag::Result<Option<fast_gate_queue::Finished>>,
    interrupt: &Interrupt,
) -> Result<(), Failure> {
    if interrupt.requested() {
        if let Ok(captured) = Captured::read(capture) {
            captured.recover(report);
        }
        report.interrupt_worker();
        if let Err(error) = launched {
            report.add([(*error).note("the interrupted gate worker's retirement was not proved")]);
        }
        return Ok(());
    }
    let finished = launched?
        .filter(|finished| finished.left == 0)
        .ok_or_else(|| fault("the gate worker's retirement could not be proved"))?;
    let Ended::Exited(status) = finished.ended else {
        return Err(fault(format!(
            "the gate worker did not settle ({:?})",
            finished.ended
        )));
    };
    let exit = status.code().and_then(|code| u8::try_from(code).ok());
    let Some(exit @ (0 | 1 | 3 | 130)) = exit else {
        return Err(fault(format!("the gate worker did not settle ({status})")));
    };
    let worker = Captured::read(capture)?.final_report()?;
    if !worker.matches(report, exit) {
        return Err(fault(
            "the gate worker's report contradicts its launch or exit",
        ));
    }
    *report = worker;
    if interrupt.requested() && exit != 130 {
        report.interrupt_worker();
    }
    Ok(())
}

struct Work<'a, 'b> {
    ctx: &'a Ctx<'a>,
    args: &'a ArgMatches,
    mode: &'a Mode<'b>,
    inputs: &'a Inputs,
    home: &'a Home,
    project: &'a ProjectId,
    queue: Queue,
    lease: &'a Lease,
}

impl Work<'_, '_> {
    fn ladder(&self, tests: Result<Picked, Failure>, report: &mut Report) -> Result<(), Failure> {
        let interrupt = Interrupt::catch().map_err(io_fault)?;
        let reuse = !self.args.get_flag("rerun")
            && std::env::var_os("CTL_MERGE").as_deref() != Some(std::ffi::OsStr::new("1"));
        let mut tests = Some(tests);
        for (index, name) in ["lint", "typecheck", "test", "check"]
            .into_iter()
            .enumerate()
        {
            let start = Instant::now();
            let row = if interrupt.requested() {
                Row::new(Status::Interrupted, Duration::ZERO, None, String::new())
            } else {
                let outcome = match name {
                    "lint" => self.native(Kind::Lint, false),
                    "typecheck" => self.native(Kind::Typecheck, reuse),
                    "test" => self.test(tests.take().expect("one test rung"), reuse),
                    _ => self.check(),
                };
                Row::outcome(
                    if name == "test" { "run" } else { name },
                    outcome,
                    start.elapsed(),
                )
            };
            let stop = row.status.stops();
            report.rungs[index] = row;
            capture::checkpoint(report, index)?;
            if stop {
                return Ok(());
            }
        }
        Ok(())
    }

    fn check(&self) -> Result<Outcome, Failure> {
        let current = crate::selection::load(self.args)?;
        let initial = &self.inputs.loaded;
        if current.root != initial.root
            || current.project != initial.project
            || current.consulted_files != initial.consulted_files
        {
            return Err(fault("the gate config changed while the ladder ran"));
        }
        Ok(check::gate(&current, &self.inputs.repo.tracked()?))
    }

    fn native(&self, kind: Kind, reuse: bool) -> Result<Outcome, Failure> {
        let pick = self.inputs.native(kind)?;
        native_check::borrowed(
            self.mode.reference().unwrap_or("all"),
            &self.inputs.loaded,
            &self.inputs.repo,
            &pick,
            (self.lease, self.home, self.project),
            reuse,
            || {
                let current = Inputs::load(self.args, self.mode)?;
                let pick = current.native(kind)?;
                Ok((current.loaded, current.repo, pick))
            },
        )
    }

    fn test(&self, picked: Result<Picked, Failure>, reuse: bool) -> Result<Outcome, Failure> {
        let picked = picked?;
        match runview::nothing_to_run(&picked) {
            Some(EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged) => {
                Ok(Outcome::new().field("outcome", "no-work"))
            }
            Some(EmptyPlan::NoTargets) => {
                Err(fault("the changes selected no runnable test target"))
            }
            None => run::gate_tests(
                self.ctx,
                self.args,
                &self.inputs.loaded,
                &picked,
                self.home,
                self.project,
                self.queue.clone(),
                self.lease,
                reuse,
            ),
        }
    }
}

pub(super) fn fault(why: impl Into<String>) -> Failure {
    Diagnostic::error(&codes::queue::COMMAND_NOT_RUN, why).into()
}

pub(super) fn io_fault(why: impl std::fmt::Display) -> Failure {
    fault(format!("the gate worker report could not settle ({why})"))
}
