//! Dispatch independent targets through their own leases in the original selection order.

mod cache;
mod reports;

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Picked, Queue, RunId, Work};
use super::{fault, finish, output_fault, queue_fault, request, sample_peaks};
use crate::frame::{LogDirectory, TargetJob, WorkerPlan};
use crate::frame::{emit, worker::Recipe};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::launch::{Interrupt, RetiredJob, StartWait};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use std::fs::File;

pub(super) fn independent(ctx: &Ctx<'_>, work: &Work<'_>) -> bool {
    let selected = &work.picked.targets;
    if ctx.path.as_slice() != ["run"]
        || selected.is_empty()
        || (selected.len() > 1 && work.filter.is_some())
    {
        return false;
    }
    let config = &work.loaded.config;
    selected
        .iter()
        .flat_map(|target| config.execution_names(target))
        .all(|name| {
            config
                .runs
                .get(name)
                .is_some_and(|run| run.needs.is_empty())
                && !config
                    .external
                    .iter()
                    .any(|external| external.targets.contains(name))
        })
}

pub(super) fn dispatch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<Diagnostic>,
    work: &Work<'_>,
) -> Result<Outcome, Failure> {
    let interrupt = Interrupt::catch().map_err(output_fault)?;
    let ledger = queue.store.activate_jobs()?;
    let mut queue = queue.clone();
    queue.store = ledger.store()?;
    let checkout = super::project::checkout_root(work.loaded)?;
    let invocation = ledger.register_invocation(RunId::new(work.run_id)?, &checkout)?;
    let _signal_fence = interrupt
        .close_invocation_on_signal(ledger.clone(), invocation.clone())
        .map_err(output_fault)?;
    let driver = Driver {
        recipe: Recipe::new(work.loaded, &queue.limits),
        ctx,
        home,
        queue: &queue,
        ledger: &ledger,
        invocation: &invocation,
        interrupt: &interrupt,
        work,
    };
    let outcome = driver.run(warnings);
    match outcome {
        Ok(Delivery::Complete(outcome)) if !interrupt.requested() => {
            ledger.drain_invocation(&invocation)?;
            Ok(outcome)
        }
        Ok(Delivery::Incomplete(outcome)) => {
            driver.close("a target did not provide a settled result");
            Ok(outcome)
        }
        result if interrupt.requested() => {
            let mut diagnostics = result.err().map(|failure| failure.0).unwrap_or_default();
            if let Err(fault) = ledger.close_invocation(
                &invocation,
                Close::Stop("the coordinator was interrupted".into()),
            ) {
                diagnostics.push(*fault);
            }
            let _ = ledger.drain_invocation(&invocation);
            Ok(Outcome::supervised(emit::failed(
                ctx.json,
                "run",
                &diagnostics,
                130,
            )))
        }
        result => {
            driver.close("the target coordinator could not finish");
            result.map(|delivery| match delivery {
                Delivery::Complete(outcome) | Delivery::Incomplete(outcome) => outcome,
            })
        }
    }
}

struct Driver<'a, 'run> {
    recipe: Recipe,
    ctx: &'a Ctx<'a>,
    home: &'a Home,
    queue: &'a Queue,
    ledger: &'a JobLedger,
    invocation: &'a Registration,
    interrupt: &'a Interrupt,
    work: &'a Work<'run>,
}

enum Delivery {
    Complete(Outcome),
    Incomplete(Outcome),
}

impl Driver<'_, '_> {
    fn run(&self, warnings: Vec<Diagnostic>) -> Result<Delivery, Failure> {
        let targets = &self.work.picked.targets;
        if let [target] = targets.as_slice() {
            let leaf = self.leaf(
                target,
                self.invocation.run.clone(),
                LogDirectory::Private,
                warnings,
            )?;
            return match leaf {
                LeafOutcome::Report(packet) => packet.render(self.ctx.json).map(Delivery::Complete),
                LeafOutcome::Abort(outcome) => Ok(Delivery::Incomplete(outcome)),
            };
        }
        let root = super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
        reports::assemble(
            self.ctx,
            self.work,
            root.path(),
            warnings,
            || self.interrupt.requested(),
            |target| {
                self.leaf(
                    target,
                    RunId::generate(),
                    LogDirectory::Invocation(root.identity()),
                    Vec::new(),
                )
            },
        )
    }

    fn close(&self, reason: &str) {
        let _ = self
            .ledger
            .close_invocation(self.invocation, Close::Stop(reason.into()));
        let _ = self.ledger.drain_invocation(self.invocation);
    }

    fn leaf(
        &self,
        target: &str,
        run: RunId,
        logs: LogDirectory,
        warnings: Vec<Diagnostic>,
    ) -> Result<LeafOutcome, Failure> {
        if let Some(outcome) = self.leaf_attempt(target, run, logs, warnings.clone())? {
            return Ok(outcome);
        }
        let matches = self
            .work
            .matches
            .ok_or_else(|| fault("the run arguments are missing"))?;
        let fresh = crate::selection::load(matches)?;
        if !fresh.config.runs.contains_key(target) {
            return Err(fault(
                "the selected target changed before ordinary execution",
            ));
        }
        let work = Work {
            loaded: &fresh,
            result_reuse: false,
            ..*self.work
        };
        let ordinary = Driver {
            work: &work,
            recipe: Recipe::new(&fresh, &self.queue.limits),
            ..*self
        };
        ordinary
            .leaf_attempt(target, RunId::generate(), logs, warnings)?
            .ok_or_else(|| fault("the ordinary job did not settle"))
    }

    fn leaf_attempt(
        &self,
        target: &str,
        run: RunId,
        logs: LogDirectory,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<Option<LeafOutcome>, Failure> {
        let picked = Picked {
            targets: vec![target.into()],
            header: self.work.picked.header.clone(),
            left_out: self.work.picked.left_out.clone(),
            selection: None,
            base: self.work.picked.base.clone(),
        };
        let work = Work {
            picked: &picked,
            run_id: run.as_str(),
            ..*self.work
        };
        let timeout = work.loaded.config.runs[target].timeout;
        let deadline = StartWait::deadline_after(timeout)?;
        let mut request = request(self.queue, &work, &mut warnings)?;
        warnings.extend(self.queue.fit_estimate(&mut request).map_err(queue_fault)?);
        if self
            .queue
            .disk_policy(&request.worktree)?
            .is_some_and(|policy| policy.needs_reclamation())
        {
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut warnings);
        }
        let (project, timing, class) = (
            request.project.clone(),
            request.target.clone(),
            request.class,
        );
        let mut plan = TargetJob {
            selection: self.work.picked.targets.clone(),
            target: target.into(),
            registration: self.invocation.clone(),
            invocation: self.invocation.clone(),
            logs,
        };
        let input = plan.input().map_err(output_fault)?;
        let report =
            rustix::fs::memfd_create(c"fast-gate-job-report", rustix::fs::MemfdFlags::CLOEXEC)
                .map(File::from)
                .map_err(output_fault)?;
        self.recipe.prepare_report(&report).map_err(output_fault)?;
        let writer = report.try_clone().map_err(output_fault)?;
        self.ledger.register_job(
            run.clone(),
            self.invocation.clone(),
            input.clone(),
            deadline,
        )?;
        let ready = self.ledger.ready_job(&run, self.invocation)?;
        let mut job = self
            .queue
            .admit_job_observed(request, &ready, self.interrupt, &mut |_| {})
            .map_err(queue_fault)?;
        if self.interrupt.requested() {
            job.finish_unstarted("the coordinator was interrupted".into())?;
            return Err(Diagnostic::error(&code::CANCELLED, "the run was interrupted").into());
        }
        let mut admitted = Some(job);
        match cache::attempt(self, &work, &plan, &input, deadline, &mut admitted)? {
            cache::Attempt::Report(outcome) => return Ok(Some(*outcome)),
            cache::Attempt::RetryOrdinary => return Ok(None),
            cache::Attempt::Ordinary => {}
        }
        job = admitted.expect("an uncached job retains its admitted lease");
        plan.registration = job.grant().registration;
        let args = crate::frame::worker_args(&WorkerPlan::Target(plan)).map_err(output_fault)?;
        let start = job.launch(&input, &args, |cmd| {
            cmd.stdout(writer);
            if self.ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        })?;
        let Launch::Started(started) = start else {
            job.finish_unstarted("the job was cancelled before launch".into())?;
            return Err(
                Diagnostic::error(&code::CANCELLED, "the job was cancelled before launch").into(),
            );
        };
        let mut peaks = [None];
        let retired = job.retire_observed(*started, self.interrupt, |slice| {
            sample_peaks(slice, &work, &mut peaks)
        })?;
        let receipt = retired.finished();
        if matches!(receipt.ended, Ended::Exited(_))
            && let Some(measured) = receipt.measured
            && let Err(d) = self
                .queue
                .store
                .record_run(&project, &timing, class, measured)
        {
            warnings.push(Diagnostic {
                severity: fast_gate_diag::Severity::Warning,
                ..*d
            });
        }
        if matches!(receipt.ended, Ended::Retired(_)) {
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut warnings);
        }
        Leaf {
            run,
            report,
            retired,
            interrupted: self.interrupt.requested(),
            warnings,
            peak: peaks[0],
        }
        .packet(self.ctx, target)
        .map(Some)
    }
}

enum LeafOutcome {
    Report(reports::Packet),
    Abort(Outcome),
}

struct Leaf {
    run: RunId,
    report: File,
    retired: RetiredJob,
    interrupted: bool,
    warnings: Vec<Diagnostic>,
    peak: Option<u64>,
}

impl Leaf {
    fn render_aborted(self, ctx: &Ctx<'_>, target: &str) -> Result<Outcome, Failure> {
        let outcome = finish(
            ctx,
            self.report,
            (self.retired.finished(), self.interrupted),
            self.warnings,
            std::iter::once((&target.to_owned(), self.peak)),
        );
        self.retired
            .finish(Verdict::Unjudged("no matching judged worker report".into()))?;
        outcome
    }

    fn packet(self, ctx: &Ctx<'_>, target: &str) -> Result<LeafOutcome, Failure> {
        let receipt = self.retired.finished();
        let Ended::Exited(status) = receipt.ended else {
            return self.render_aborted(ctx, target).map(LeafOutcome::Abort);
        };
        if self.interrupted
            || receipt.left != 0
            || status.code() == Some(130)
            || status.code().is_none()
        {
            return self.render_aborted(ctx, target).map(LeafOutcome::Abort);
        }
        let exit = status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .ok_or_else(|| fault("unreadable worker exit"))?;
        let result = reports::Packet::read(
            self.report,
            &self.run,
            target,
            exit,
            self.warnings,
            receipt.temp,
        );
        self.retired.finish(reports::verdict(&result))?;
        let packet = result?;
        if packet.has_target() {
            Ok(LeafOutcome::Report(packet))
        } else {
            packet.render(ctx.json).map(LeafOutcome::Abort)
        }
    }
}
