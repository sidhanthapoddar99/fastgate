//! Dispatch independent targets through their own leases in the original selection order.

mod parallel;
mod reports;
mod staging;

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Picked, Queue, RunId, Work};
use super::{fault, finish, output_fault, queue_fault, request, sample_peaks};
use crate::frame::{LogDirectory, TargetJob, WorkerPlan};
use crate::frame::{emit, worker::Recipe};
use fast_gate_config::{JobId, RunKind};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::launch::{Interrupt, RetiredJob, StartWait};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use fast_gate_run::session::graph::Graph;
use std::fs::File;

pub(super) fn independent(ctx: &Ctx<'_>, work: &Work<'_>) -> bool {
    ctx.path.as_slice() == ["run"]
        && !work.picked.targets.is_empty()
        && (staged(work).is_some() || serial_reason(work).is_none())
}

fn staged<'a>(work: &'a Work<'a>) -> Option<&'a fast_gate_config::PrepareOutput> {
    let [parent] = work.picked.targets.as_slice() else {
        return None;
    };
    let config = &work.loaded.config;
    let output = config.runs.get(parent)?.prepare_output.as_ref()?;
    let graph = Graph::<Registration>::select(
        &config.graph,
        &work.picked.targets,
        work.filter,
        work.fail_fast,
    )
    .ok()?;
    if has_external(config, &graph) || staging::Plan::select(work, &graph).is_none() {
        return None;
    }
    Some(output)
}

fn has_external(config: &fast_gate_config::Config, graph: &Graph<Registration>) -> bool {
    graph.nodes().any(|id| {
        let name = match id {
            JobId::Part { name, .. } | JobId::Target(name) => name,
            JobId::Step(_) | JobId::Prepare => return false,
        };
        config
            .external
            .iter()
            .any(|external| external.targets.contains(name))
    })
}

pub(super) fn serial_reason(work: &Work<'_>) -> Option<String> {
    let selected = &work.picked.targets;
    let config = &work.loaded.config;
    let graph =
        Graph::<Registration>::select(&config.graph, selected, work.filter, work.fail_fast).ok()?;
    if let Some(plan) = staging::Plan::select(work, &graph) {
        return Some(format!(
            "serial execution preserves the shared preparation for {}",
            plan.steps.join(", ")
        ));
    }
    if has_external(config, &graph) {
        return Some("serial execution preserves the shared external resources".into());
    }
    None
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
    let ledger = if staged(work).is_some() {
        ledger.activate_outputs()?
    } else {
        ledger
    };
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
            match ledger.drain_invocation(&invocation) {
                Ok(()) => Ok(outcome),
                Err(diag) => {
                    driver.close("the queue could not verify invocation retirement");
                    record_unsettled(ctx, outcome, *diag)
                }
            }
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

fn record_unsettled(ctx: &Ctx<'_>, outcome: Outcome, diag: Diagnostic) -> Result<Outcome, Failure> {
    let mut printed = emit::result(ctx.json, "run", Ok(outcome));
    printed.exit = 3;
    if ctx.json {
        let mut doc: serde_json::Value =
            serde_json::from_str(&printed.stdout).map_err(output_fault)?;
        doc["ok"] = false.into();
        doc["exit_code"] = 3.into();
        reports::append_warnings(&mut doc, &mut printed.stderr, vec![diag])?;
        printed.stdout = emit::bounded_json(&doc, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
        printed.stderr.clear();
    } else {
        printed
            .stderr
            .push_str(&fast_gate_diag::render::text(&diag));
    }
    Ok(Outcome::supervised(printed))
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
            if let Some(parts) = self.parts(target) {
                let root = super::super::run_dir(self.home, self.work.project, self.work.run_id)?;
                return self
                    .parallel(target, parts, &root, warnings)
                    .and_then(|packet| packet.render(self.ctx.json))
                    .map(Delivery::Complete);
            }
            let leaf = self.leaf(
                target,
                self.invocation.run.clone(),
                LogDirectory::Private,
                warnings,
            )?;
            return match leaf.packet(self.ctx, target)? {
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
                if let Some(parts) = self.parts(target) {
                    let packet = self.parallel(target, parts, &root, Vec::new())?;
                    return Ok(LeafOutcome::Report(packet));
                }
                self.leaf(
                    target,
                    RunId::generate(),
                    LogDirectory::Invocation(root.identity()),
                    Vec::new(),
                )?
                .packet(self.ctx, target)
            },
        )
    }

    fn parts(&self, target: &str) -> Option<&[String]> {
        match &self.work.loaded.config.runs.get(target)?.kind {
            RunKind::Parts(parts) => Some(parts),
            _ => None,
        }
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
    ) -> Result<Leaf, Failure> {
        let plan = TargetJob {
            selection: self.work.picked.targets.clone(),
            target: target.into(),
            part: None,
            staging: None,
            registration: self.invocation.clone(),
            invocation: self.invocation.clone(),
            logs,
        };
        let (request, prepared) = self.register(plan, run, warnings)?;
        let ready = self.ledger.ready_job(&prepared.run, self.invocation)?;
        let job = self
            .queue
            .admit_job_observed(request, &ready, self.interrupt, &mut |_| {})
            .map_err(queue_fault)?;
        match self.start(prepared, job)? {
            Launching::Started(active) => self.retire(active),
            Launching::NotRun => Err(Diagnostic::error(
                &code::CANCELLED,
                "the job was cancelled before launch",
            )
            .into()),
        }
    }

    fn register(
        &self,
        plan: TargetJob,
        run: RunId,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<(fast_gate_queue::Request, Prepared), Failure> {
        let name = plan.part.as_ref().unwrap_or(&plan.target);
        let picked = Picked {
            targets: vec![name.clone()],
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
        let timeout = work.loaded.config.runs[name].timeout;
        let deadline = StartWait::deadline_after(timeout)?;
        let timing_key = match (&plan.part, plan.staging.as_deref()) {
            (Some(part), Some(crate::frame::worker::StagingJob::Read { .. })) => {
                Some(format!("run:published-part:{}::{part}", plan.target))
            }
            (Some(part), _) => Some(format!("run:part:{}::{part}", plan.target)),
            (_, Some(crate::frame::worker::StagingJob::Produce { .. })) => {
                Some(format!("run:prepare:{}", plan.target))
            }
            _ => None,
        };
        let mut request = request(self.queue, &work, timing_key, &mut warnings)?;
        if plan.part.is_some() {
            request.ask.threads_max = part_width(&work.loaded.config.runs[name]);
        } else if matches!(
            plan.staging.as_deref(),
            Some(crate::frame::worker::StagingJob::Produce { .. })
        ) {
            request.ask.threads_max = 1;
        }
        warnings.extend(self.queue.fit_estimate(&mut request).map_err(queue_fault)?);
        if self
            .queue
            .disk_policy(&request.worktree)?
            .is_some_and(|policy| policy.needs_reclamation())
        {
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut warnings);
        }
        let input = plan.input().map_err(output_fault)?;
        let report =
            rustix::fs::memfd_create(c"fast-gate-job-report", rustix::fs::MemfdFlags::CLOEXEC)
                .map(File::from)
                .map_err(output_fault)?;
        self.recipe.prepare_report(&report).map_err(output_fault)?;
        self.ledger.register_job(
            run.clone(),
            self.invocation.clone(),
            input.clone(),
            deadline,
        )?;
        let prepared = Prepared {
            plan,
            run,
            report,
            input,
            project: request.project.clone(),
            timing: request.target.clone(),
            class: request.class,
            warnings,
        };
        Ok((request, prepared))
    }

    fn start(
        &self,
        mut prepared: Prepared,
        mut job: fast_gate_queue::jobs::lifecycle::AdmittedJob,
    ) -> Result<Launching, Failure> {
        if self.interrupt.requested() {
            job.finish_unstarted("the coordinator was interrupted".into())?;
            return Ok(Launching::NotRun);
        }
        prepared.plan.registration = job.grant().registration;
        let args = crate::frame::worker_args(&WorkerPlan::Target(prepared.plan.clone()))
            .map_err(output_fault)?;
        let writer = prepared.report.try_clone().map_err(output_fault)?;
        let start = job.launch(&prepared.input, &args, |cmd| {
            cmd.stdout(writer);
            if self.ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        })?;
        let Launch::Started(started) = start else {
            job.finish_unstarted("the job was cancelled before launch".into())?;
            return Ok(Launching::NotRun);
        };
        Ok(Launching::Started(Box::new(Active {
            prepared,
            job,
            started,
        })))
    }

    fn retire(&self, active: Box<Active>) -> Result<Leaf, Failure> {
        let Active {
            mut prepared,
            job,
            started,
        } = *active;
        let picked = Picked {
            targets: vec![prepared.plan.target.clone()],
            header: self.work.picked.header.clone(),
            left_out: self.work.picked.left_out.clone(),
            selection: None,
            base: self.work.picked.base.clone(),
        };
        let work = Work {
            picked: &picked,
            run_id: prepared.run.as_str(),
            ..*self.work
        };
        let mut peaks = [None];
        let retired = job.retire_observed(*started, self.interrupt, |slice| {
            sample_peaks(slice, &work, &mut peaks);
        })?;
        let receipt = retired.finished();
        if let Err(d) = self.queue.store.record_finished_run(
            &prepared.project,
            &prepared.timing,
            prepared.class,
            receipt,
        ) {
            prepared.warnings.push(Diagnostic {
                severity: fast_gate_diag::Severity::Warning,
                ..*d
            });
        }
        if matches!(receipt.ended, Ended::Retired(_)) {
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut prepared.warnings);
        }
        Ok(Leaf {
            run: prepared.run,
            target: prepared.plan.target,
            part: prepared.plan.part,
            report: prepared.report,
            retired,
            interrupted: self.interrupt.requested(),
            warnings: prepared.warnings,
            peak: peaks[0],
        })
    }
}

fn part_width(run: &fast_gate_config::Run) -> u32 {
    let max = match &run.kind {
        RunKind::Command { .. } => return 1,
        RunKind::CargoTest(test) => test.threads,
        RunKind::Nextest(test) => test.threads,
        RunKind::Parts(_) => unreachable!("a part is a leaf"),
    };
    max.map_or(u32::MAX, std::num::NonZeroU32::get)
}

struct Prepared {
    plan: TargetJob,
    run: RunId,
    report: File,
    input: String,
    project: String,
    timing: String,
    class: super::Class,
    warnings: Vec<Diagnostic>,
}

struct Active {
    prepared: Prepared,
    job: fast_gate_queue::jobs::lifecycle::AdmittedJob,
    started: Box<fast_gate_queue::Started>,
}

enum Launching {
    Started(Box<Active>),
    NotRun,
}

enum LeafOutcome {
    Report(reports::Packet),
    Abort(Outcome),
}

struct Leaf {
    run: RunId,
    target: String,
    part: Option<String>,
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
