//! Dispatch independent targets through their own leases in the original selection order.

mod reports;

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Picked, Queue, RunId, Work};
use super::{fault, finish, output_fault, queue_fault, request, sample_peaks};
use crate::frame::worker::Recipe;
use crate::frame::{LogDirectory, TargetJob, WorkerPlan};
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
    let ledger = queue.store.activate_jobs()?;
    let mut queue = queue.clone();
    queue.store = ledger.store()?;
    let checkout = super::project::checkout_root(work.loaded)?;
    let invocation = ledger.register_invocation(RunId::new(work.run_id)?, &checkout)?;
    let driver = Driver {
        recipe: Recipe::new(work.loaded, &queue.limits),
        ctx,
        home,
        queue: &queue,
        ledger: &ledger,
        invocation: &invocation,
        work,
    };
    match driver.run(warnings) {
        Ok(outcome) => {
            ledger.drain_invocation(&invocation)?;
            Ok(outcome)
        }
        Err(failure) => {
            let _ = ledger.close_invocation(
                &invocation,
                Close::Stop("the target coordinator could not finish".into()),
            );
            let _ = ledger.drain_invocation(&invocation);
            Err(failure)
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
    work: &'a Work<'run>,
}

impl Driver<'_, '_> {
    fn run(&self, warnings: Vec<Diagnostic>) -> Result<Outcome, Failure> {
        let targets = &self.work.picked.targets;
        if let [target] = targets.as_slice() {
            return self
                .leaf(
                    target,
                    self.invocation.run.clone(),
                    LogDirectory::Private,
                    warnings,
                )?
                .render(self.ctx, target);
        }
        let root = super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
        let mut reports = reports::Reports::new(self.work);
        for (index, target) in targets.iter().enumerate() {
            let output = self.leaf(
                target,
                RunId::generate(),
                LogDirectory::Invocation(root.identity()),
                Vec::new(),
            )?;
            let leaf = match output.packet(self.ctx, target)? {
                LeafOutcome::Report(leaf) => leaf,
                LeafOutcome::Abort(outcome) => return Ok(outcome),
            };
            if reports.push(leaf, &targets[index + 1..])? {
                break;
            }
        }
        reports.finish(self.ctx, root.path(), warnings)
    }

    fn leaf(
        &self,
        target: &str,
        run: RunId,
        logs: LogDirectory,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<Leaf, Failure> {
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
        let interrupt = Interrupt::catch().map_err(output_fault)?;
        self.ledger.register_job(
            run.clone(),
            self.invocation.clone(),
            input.clone(),
            deadline,
        )?;
        let ready = self.ledger.ready_job(&run, self.invocation)?;
        let mut job = self
            .queue
            .admit_job(request, &ready, &mut |_| {})
            .map_err(queue_fault)?;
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
        let retired = job.retire_observed(*started, &interrupt, |slice| {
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
        Ok(Leaf {
            run,
            report,
            retired,
            interrupted: interrupt.requested(),
            warnings,
            peak: peaks[0],
        })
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
    fn render(self, ctx: &Ctx<'_>, target: &str) -> Result<Outcome, Failure> {
        let receipt = self.retired.finished();
        let outcome = finish(
            ctx,
            self.report,
            (receipt, self.interrupted),
            self.warnings,
            std::iter::once((&target.to_owned(), self.peak)),
        );
        let verdict = match (&receipt.ended, &outcome) {
            (Ended::Exited(exit), Ok(_)) if !self.interrupted && exit.success() => Verdict::Pass,
            (Ended::Exited(exit), Ok(_)) if exit.code() == Some(1) => Verdict::Fail,
            _ => Verdict::Unjudged("no matching judged worker report".into()),
        };
        self.retired.finish(verdict)?;
        outcome
    }

    fn packet(self, ctx: &Ctx<'_>, target: &str) -> Result<LeafOutcome, Failure> {
        let receipt = self.retired.finished();
        let Ended::Exited(status) = receipt.ended else {
            return self.render(ctx, target).map(LeafOutcome::Abort);
        };
        if self.interrupted
            || receipt.left != 0
            || status.code() == Some(130)
            || status.code().is_none()
        {
            return self.render(ctx, target).map(LeafOutcome::Abort);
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
        let verdict = match (&result, exit) {
            (Ok(_), 0) => Verdict::Pass,
            (Ok(_), 1) => Verdict::Fail,
            _ => Verdict::Unjudged("no matching judged worker report".into()),
        };
        self.retired.finish(verdict)?;
        result.map(LeafOutcome::Report)
    }
}
