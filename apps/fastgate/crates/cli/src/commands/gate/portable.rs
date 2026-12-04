//! One portable queue grant for the selected rungs.

use super::{
    TARGET, capture, limits,
    plan::{Inputs, Mode, Selection},
    report::{Report, Row},
};
use crate::commands::{
    check,
    native_check::{self, Kind},
    portable, queue, run,
};
use crate::frame::{
    WorkerPlan,
    spec::{Ctx, Failure, Outcome},
};
use crate::runview::{self, EmptyPlan, record};
use clap::ArgMatches;
use fastgate_diag::Diagnostic;
use fastgate_queue::Lease;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::git::Repo;
use std::time::Instant;

pub(super) fn fault(cause: impl std::fmt::Display) -> Failure {
    portable::fault(cause)
}

pub(super) fn io_fault(cause: impl std::fmt::Display) -> Failure {
    portable::fault(cause)
}

pub(super) fn run(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    mode: &Mode<'_>,
    report: &mut Report,
) -> Result<Vec<Diagnostic>, Failure> {
    let loaded = run::session_environment::load(args)?;
    let repo = Repo::open(&loaded.root)?;
    let want_worker = ctx.run_worker.is_some();
    let _checkout = (!want_worker)
        .then(|| run::ordinary_cache::checkout_lock(&repo.git_dir, true))
        .transpose()
        .map_err(fault)?;
    let selection = Selection::make(loaded, repo, mode)?;
    let inputs = &selection.inputs;
    report.root = Some(inputs.loaded.root.clone());
    report.base = inputs.base().map(str::to_owned);
    let home = Home::open(&fastgate_store::locate()?)?;
    let project = runview::project_id_with(&inputs.loaded, || Ok(inputs.repo.common_dir()?))?;
    let (queue, mut warnings) = queue::open_for(&home)?;
    let cap = limits::read(args);
    let binding = limits::bind(&inputs.binding(selection.tests.as_ref().ok())?, mode, cap);
    let request = portable::request(&queue, &inputs.loaded, &project, TARGET, cap, &mut warnings)?;
    if let Some(worker) = &ctx.run_worker {
        let lease = portable::verify(&queue, &request, &inputs.loaded, None)?;
        if !matches!(worker, WorkerPlan::Gate { binding: expected } if *expected == binding) {
            return Err(fault("the gate plan changed while waiting for its lease"));
        }
        report.lease = Some(lease.run().to_string());
        let work = Work {
            ctx,
            args,
            mode,
            home: &home,
            project: &project,
            lease: &lease,
            binding: &binding,
        };
        work.run(selection, report)?;
    } else {
        report.lease = Some(request.run.to_string());
        let finished = portable::supervise(
            ctx,
            &queue,
            request,
            &inputs.loaded,
            WorkerPlan::Gate { binding },
            None,
        )?;
        let capture = capture::Captured::read(finished.stdout)?;
        if finished.exit == 130 {
            capture.recover(report);
            report.interrupt_worker();
            return Ok(warnings);
        }
        let received = capture.final_report()?;
        report.complete_worker(received, finished.exit)?;
        if let Some(row) = report.pending_timings.take() {
            let history = record::History {
                home,
                project,
                root: inputs.loaded.root.clone(),
                rows: vec![row],
            };
            history.settle(finished.exit);
        }
    }
    Ok(warnings)
}

struct Work<'a, 'b> {
    ctx: &'a Ctx<'a>,
    args: &'a ArgMatches,
    mode: &'a Mode<'b>,
    home: &'a Home,
    project: &'a ProjectId,
    lease: &'a Lease,
    binding: &'a str,
}

impl Work<'_, '_> {
    fn run(
        self,
        Selection { inputs, tests }: Selection,
        report: &mut Report,
    ) -> Result<(), Failure> {
        let mut tests = Some(tests);
        for index in report.requested_rungs() {
            let started = Instant::now();
            let (name, outcome) = match index {
                0 => ("lint", self.native(&inputs, Kind::Lint)),
                1 => ("typecheck", self.native(&inputs, Kind::Typecheck)),
                2 => (
                    "run",
                    self.tests(
                        &inputs,
                        tests.take().expect("one test rung")?,
                        &mut report.pending_timings,
                    ),
                ),
                _ => ("check", self.check(&inputs)),
            };
            let row = Row::outcome(name, outcome, started.elapsed());
            let stop = row.status.stops();
            report.rungs[index] = row;
            capture::checkpoint(report, index)?;
            if stop {
                break;
            }
        }
        Ok(())
    }

    fn native(&self, inputs: &Inputs, kind: Kind) -> Result<Outcome, Failure> {
        let pick = inputs.native(kind)?;
        native_check::portable_check(
            self.mode.reference().unwrap_or("all"),
            &inputs.loaded,
            &inputs.repo,
            &pick,
            self.lease,
            self.project,
        )
    }

    fn tests(
        &self,
        inputs: &Inputs,
        picked: crate::runview::Picked,
        timings: &mut Option<record::Pending>,
    ) -> Result<Outcome, Failure> {
        let current = Inputs::load(self.args, self.mode)?;
        let current_tests = current.tests(self.mode)?;
        let cap = limits::read(self.args);
        if limits::bind(&current.binding(Some(&current_tests))?, self.mode, cap) != self.binding {
            return Err(fault("the gate plan changed before its test rung"));
        }
        match runview::nothing_to_run(&picked) {
            Some(EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged) => {
                Ok(Outcome::new().field("outcome", "no-work"))
            }
            Some(EmptyPlan::NoTargets) => {
                Err(fault("the changes selected no runnable test target"))
            }
            None => {
                let (outcome, pending) = run::gate_tests(
                    self.ctx,
                    &inputs.loaded,
                    &picked,
                    self.home,
                    self.project,
                    self.lease,
                )?;
                *timings = pending;
                Ok(outcome)
            }
        }
    }

    fn check(&self, inputs: &Inputs) -> Result<Outcome, Failure> {
        let current = crate::selection::load(self.args)?;
        let initial = &inputs.loaded;
        if current.root != initial.root
            || current.project != initial.project
            || current.consulted_files != initial.consulted_files
        {
            return Err(fault("the gate config changed while the ladder ran"));
        }
        Ok(check::gate(&current, &inputs.repo.tracked()?))
    }
}
