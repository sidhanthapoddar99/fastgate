//! Dispatch the ready jobs of a selected invocation through their own leases.

mod parallel;
mod reports;

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Picked, Queue, RunId, Work};
use super::{fault, finish, fund_gate_worker, output_fault, queue_fault, request, sample_peaks};
use crate::frame::{LogDirectory, TargetJob, WorkerPlan};
use crate::frame::{emit, worker::Recipe};
use crate::runview::record;
use fastgate_config::{JobId, RunKind};
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::history::{MeasuredRun, WorkloadHistory};
use fastgate_queue::jobs::invocation::Close;
use fastgate_queue::jobs::lifecycle::Verdict;
use fastgate_queue::launch::{HandoffWait, Interrupt, RetiredJob, StartWait};
use fastgate_queue::model::Registration;
use fastgate_queue::store::JobLedger;
use fastgate_queue::{Request, TOOL_WIDTH_ENV_NAMES};
use fastgate_run::session::graph::Graph;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, sync::Mutex};

fn digest(work: &Work<'_>, value: &impl serde::Serialize) -> Option<String> {
    let value = serde_json::to_value(value).ok()?;
    let redactor = fastgate_run::session::run_redactor(&work.loaded.config, work.filter);
    let hidden = |text: &str| redactor.apply(text) != text;
    if contains_secret(&value, &hidden) {
        return None;
    }
    serde_json::to_vec(&value).ok().map(|bytes| {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

fn contains_secret(value: &serde_json::Value, hidden: &impl Fn(&str) -> bool) -> bool {
    match value {
        serde_json::Value::String(text) => hidden(text),
        serde_json::Value::Array(items) => items.iter().any(|item| contains_secret(item, hidden)),
        serde_json::Value::Object(fields) => fields
            .iter()
            .any(|(name, item)| hidden(name) || contains_secret(item, hidden)),
        _ => false,
    }
}

fn workload(work: &Work<'_>, name: &str) -> Option<String> {
    let run = &work.loaded.config.runs[name];
    let case = match &run.kind {
        RunKind::Command { .. } if work.filter.is_some() => return None,
        RunKind::Command {
            threads: Some(width),
            junit,
            ..
        } => {
            let overrides = TOOL_WIDTH_ENV_NAMES.map(|key| run.env.get(key));
            return digest(work, &("command-width-v1", name, width, junit, overrides));
        }
        RunKind::Command { junit: false, .. } => name,
        RunKind::Rust(_) | RunKind::CargoTest(_) | RunKind::Go(_) => match work.filter {
            Some(fastgate_run::contract::Filter::Case(case)) => &case.0,
            None => name,
            _ => return None,
        },
        _ => return None,
    };
    digest(work, &[case])
}

pub(super) fn select(work: &Work<'_>) -> Result<Graph<Registration>, String> {
    let mut graph = selected_graph(work)?;
    let config = &work.loaded.config;
    if has_external(config, &work.picked.targets, &graph) {
        return Err("serial execution preserves the shared external resources".into());
    }
    let steps: Vec<_> = graph
        .nodes()
        .filter_map(|id| match id {
            JobId::Step(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if steps.is_empty() {
        return Ok(graph);
    }
    if steps
        .iter()
        .any(|name| !config.steps[*name].outputs.is_empty())
        || verify_serial_recipe(work).is_ok()
    {
        return Err(format!(
            "serial execution preserves the shared preparation for {}",
            steps.join(", ")
        ));
    }
    graph
        .prepare_in_leaves()
        .map_err(|_| "the selection could not prepare locally".to_owned())?;
    Ok(graph)
}

fn selected_graph(work: &Work<'_>) -> Result<Graph<Registration>, String> {
    Graph::select(
        &work.loaded.config.graph,
        &work.picked.targets,
        work.filter,
        work.fail_fast,
    )
    .map_err(|target| format!("the selected target `{target}` has no graph"))
}

pub(super) fn verify_serial_recipe(work: &Work<'_>) -> Result<(), Failure> {
    fastgate_run::session::graph::verify_serial_recipe(
        &work.loaded.config.graph,
        &work.picked.targets,
        None,
        work.filter,
    )?;
    Ok(())
}

fn has_external(
    config: &fastgate_config::Config,
    selected: &[String],
    graph: &Graph<Registration>,
) -> bool {
    selected
        .iter()
        .chain(graph.nodes().filter_map(|id| match id {
            JobId::Part { name, .. } | JobId::Target(name) => Some(name),
            JobId::Step(_) | JobId::Prepare(_) => None,
        }))
        .any(|name| {
            config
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
    graph: Graph<Registration>,
) -> Result<Outcome, Failure> {
    let interrupt = Interrupt::catch().map_err(output_fault)?;
    let ledger = &queue.store;
    let checkout = super::project::checkout_root(work.loaded)?;
    let invocation = ledger.register_invocation(RunId::new(work.run_id)?, &checkout)?;
    let _signal_fence = interrupt
        .close_invocation_on_signal(ledger.clone(), invocation.clone())
        .map_err(output_fault)?;
    let handoff_waits = Mutex::default();
    let pending_timings = Mutex::default();
    let driver = Driver {
        recipe: Recipe::new(work.loaded, &queue.limits, &work.picked.rust_scopes),
        ctx,
        home,
        queue,
        ledger,
        invocation: &invocation,
        interrupt: &interrupt,
        work,
        handoff_waits: &handoff_waits,
        timings: &pending_timings,
    };
    let mut timings = Vec::new();
    let outcome = driver.run(graph, warnings);
    let settled = match outcome {
        Ok(Delivery::Complete(outcome)) => {
            let exit = if interrupt.requested() { 130 } else { 3 };
            match ledger.drain_invocation(&invocation) {
                Ok(()) if interrupt.requested() => record_status(ctx, outcome, 130, None),
                Ok(()) => {
                    timings = std::mem::take(
                        &mut *pending_timings
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                    Ok(outcome)
                }
                Err(diag) => {
                    driver.close("the queue could not verify invocation retirement");
                    record_status(ctx, outcome, exit, Some(*diag))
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
    };
    let waits = handoff_waits
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let settled = super::with_handoff_waits(ctx, settled?, waits)?;
    super::keep_timings(ctx, home, work, &settled, timings);
    Ok(settled)
}

fn record_status(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    exit: u8,
    diag: Option<Diagnostic>,
) -> Result<Outcome, Failure> {
    let mut printed = emit::result(ctx.json, "run", Ok(outcome));
    reports::not_green(&mut printed, ctx.json, exit, diag)?;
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
    handoff_waits: &'a Mutex<BTreeMap<RunId, HandoffWait>>,
    timings: &'a Mutex<Vec<record::Pending>>,
}

enum Delivery {
    Complete(Outcome),
    Incomplete(Outcome),
}

impl Driver<'_, '_> {
    fn run(
        &self,
        graph: Graph<Registration>,
        warnings: Vec<Diagnostic>,
    ) -> Result<Delivery, Failure> {
        let targets = &self.work.picked.targets;
        if let [target] = targets.as_slice()
            && self.parts(target).is_none()
        {
            let leaf = self.leaf(
                target,
                self.invocation.run.clone(),
                LogDirectory::Private,
                warnings,
            )?;
            return match leaf {
                LeafOutcome::Report(mut packet) => {
                    self.keep_timings(packet.timing.take().map(|(row, _)| row));
                    packet.render(self.ctx.json).map(Delivery::Complete)
                }
                LeafOutcome::Abort(outcome) => Ok(Delivery::Incomplete(outcome)),
            };
        }
        self.parallel(graph, warnings)
    }

    fn keep_timings(&self, rows: impl IntoIterator<Item = record::Pending>) {
        self.timings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(rows);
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
    ) -> Result<LeafOutcome, Failure> {
        let assignment = TargetJob {
            selection: self.work.picked.targets.clone(),
            target: target.into(),
            part: None,
            registration: self.invocation.clone(),
            invocation: self.invocation.clone(),
            logs,
        };
        let (mut request, draft) = self.draft(assignment, run, u32::MAX, warnings)?;
        fund_gate_worker(self.queue, self.work, &mut request)?;
        self.execute_leaf(target, request, draft)
    }

    fn execute_leaf(
        &self,
        target: &str,
        request: Request,
        draft: Draft,
    ) -> Result<LeafOutcome, Failure> {
        let mut prepared = self.register(draft)?;
        let ready = self.ledger.ready_job(&prepared.run, self.invocation)?;
        let queue = self.admission_queue(&request, &mut prepared)?;
        let job = queue
            .admit_job_observed(request, &ready, self.interrupt, &mut |verdict| {
                self.ctx
                    .admission
                    .observe_in(&queue, &prepared.run, target, verdict);
            })
            .map_err(queue_fault)?;
        let Launching::Started(active) = self.start(prepared, job)? else {
            return Err(
                Diagnostic::error(&code::CANCELLED, "the job was cancelled before launch").into(),
            );
        };
        self.retire(active)?.packet(self, target)
    }

    fn draft(
        &self,
        plan: TargetJob,
        run: RunId,
        threads_max: u32,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<(Request, Draft), Failure> {
        let name = plan.part.as_ref().unwrap_or(&plan.target);
        let picked = Picked {
            targets: vec![name.clone()],
            header: self.work.picked.header.clone(),
            left_out: self.work.picked.left_out.clone(),
            selection: None,
            base: self.work.picked.base.clone(),
            reasons: Default::default(),
            rust_scopes: Default::default(),
        };
        let work = Work {
            picked: &picked,
            run_id: run.as_str(),
            ..*self.work
        };
        let timeout = work.loaded.config.runs[name].timeout;
        let deadline = StartWait::deadline_after(timeout)?;
        let timing_key = plan
            .part
            .as_ref()
            .map(|part| format!("run:part:{}::{part}", plan.target));
        let (mut request, history) = request(
            self.queue,
            &work,
            timing_key,
            workload(&work, name),
            &mut warnings,
        )?;
        request.ask.threads_max = threads_max;
        let width = work.loaded.config.runs[name].kind.command_width();
        if let Some(width) = width {
            request.ask.threads_min = width;
            request.ask.threads_max = width;
        }
        if let Some(estimate) = history.as_ref().and_then(WorkloadHistory::estimate) {
            estimate.apply(&mut request, 0);
        }
        if let Some(warning) = self
            .queue
            .fit_default_memory(&mut request)
            .map_err(queue_fault)?
        {
            warnings.push(match width {
                Some(width) => warning.note(format!("target `{name}` requests {width} threads")),
                None => warning,
            });
        }
        Ok((
            request,
            Draft {
                plan,

                run,
                deadline,
                history,
                warnings,
            },
        ))
    }

    fn admission_queue(
        &self,
        request: &Request,
        prepared: &mut Prepared,
    ) -> Result<Queue, Failure> {
        let mut queue = self.queue.clone();
        queue
            .disk_paths
            .extend(super::super::disks::job(self.work.loaded, &prepared.plan)?);
        if queue
            .disk_policy(&request.worktree)?
            .is_some_and(|policy| policy.needs_reclamation())
        {
            fastgate_run::folder::Scratch::sweep_only(self.home.root(), &mut prepared.warnings);
        }
        Ok(queue)
    }

    fn register(&self, draft: Draft) -> Result<Prepared, Failure> {
        let Draft {
            plan,

            run,
            deadline,
            history,
            warnings,
        } = draft;
        let input = plan.input().map_err(output_fault)?;
        let report =
            rustix::fs::memfd_create(c"fastgate-job-report", rustix::fs::MemfdFlags::CLOEXEC)
                .map(File::from)
                .map_err(output_fault)?;
        self.recipe.prepare_report(&report).map_err(output_fault)?;
        self.ledger.register_job(
            run.clone(),
            self.invocation.clone(),
            input.clone(),
            deadline,
        )?;
        Ok(Prepared {
            plan,

            run,
            report,
            input,
            deadline,
            history,
            warnings,
        })
    }

    fn start(
        &self,
        mut prepared: Prepared,
        mut job: fastgate_queue::jobs::lifecycle::AdmittedJob,
    ) -> Result<Launching, Failure> {
        if self.interrupt.requested() {
            job.finish_unstarted("the coordinator was interrupted".into())?;
            return Ok(Launching::NotRun);
        }
        prepared.plan.registration = job.grant().registration;
        let channel = crate::frame::events::worker::Channel::new(
            self.ctx.live,
            prepared.run.as_str(),
            vec![prepared.plan.target.clone()],
            prepared.plan.part.clone(),
        );
        let args = self
            .work
            .worker_args(
                &WorkerPlan::Target(Box::new(prepared.plan.clone())),
                channel
                    .as_ref()
                    .map(crate::frame::events::worker::Channel::address),
            )
            .map_err(output_fault)?;
        let writer = prepared.report.try_clone().map_err(output_fault)?;
        let setup = |cmd: &mut std::process::Command| {
            cmd.stdout(writer);
            if self.ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        };
        let start = if gate_native_suite(self.work, &prepared.plan) {
            job.launch_gate(&prepared.input, &args, setup)
        } else {
            job.launch(&prepared.input, &args, setup)
        }?;
        let Launch::Started(mut started) = start else {
            job.finish_unstarted("the job was cancelled before launch".into())?;
            return Ok(Launching::NotRun);
        };
        if let Some(channel) = channel {
            channel.observe(&mut started);
        }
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
            reasons: Default::default(),
            rust_scopes: Default::default(),
        };
        let work = Work {
            picked: &picked,
            run_id: prepared.run.as_str(),
            ..*self.work
        };
        let mut peaks = [None];
        let grant = job.grant().grant;
        let complete = || {
            !self.interrupt.requested()
                && reports::proves_completion(
                    &prepared.report,
                    &prepared.run,
                    &prepared.plan,
                    self.home,
                    work.project,
                )
        };
        let retired = job.retire_observed(
            *started,
            self.interrupt,
            |slice| sample_peaks(slice, &work, &mut peaks),
            gate_native_suite(self.work, &prepared.plan).then_some(&complete as &dyn Fn() -> bool),
        )?;
        let receipt = retired.finished();
        if let Some(mut wait) = receipt.handoff_wait.clone() {
            let redactor =
                fastgate_run::session::run_redactor(&self.work.loaded.config, self.work.filter);
            wait.reason = redactor.apply(&wait.reason);
            self.handoff_waits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(prepared.run.clone(), wait);
        }
        let stopped = matches!(receipt.ended, Ended::Retired(_));
        if receipt.memory_max_events > 0
            && matches!(receipt.ended, Ended::Exited(status) if status.success())
        {
            prepared.warnings.push(Diagnostic::warning(
                &fastgate_diag::codes::queue::MEMORY_THROTTLED,
                format!(
                    "{} passed with {} max events at {}",
                    prepared.plan.target,
                    receipt.memory_max_events,
                    fastgate_queue::bytes(grant.memory)
                ),
            ));
        }
        if stopped {
            fastgate_run::folder::Scratch::sweep_only(self.home.root(), &mut prepared.warnings);
        }
        let whole_workload = work.filter.is_none();
        Ok(Leaf {
            run: prepared.run,
            target: prepared.plan.target,
            part: prepared.plan.part,

            report: prepared.report,
            history: prepared.history,
            whole_workload,
            retired,
            grant_memory: grant.memory,
            interrupted: self.interrupt.requested(),
            warnings: prepared.warnings,
            peak: peaks[0],
        })
    }
}

fn gate_native_suite(work: &Work<'_>, plan: &TargetJob) -> bool {
    let name = plan.part.as_ref().unwrap_or(&plan.target);
    work.worker_command.is_some()
        && work.filter.is_none()
        && matches!(
            work.loaded.config.runs[name].kind,
            RunKind::Rust(_) | RunKind::CargoTest(_)
        )
}

fn leaf_width(run: &fastgate_config::Run) -> u32 {
    let max = match &run.kind {
        RunKind::Command { .. } => return 1,
        RunKind::PerFile(test) => test.threads,
        RunKind::Rust(test) => test.threads,
        RunKind::CargoTest(test) => test.threads,
        RunKind::Go(test) => test.threads,
        RunKind::Parts(_) => unreachable!("a part is a leaf"),
    };
    max.map_or(u32::MAX, std::num::NonZeroU32::get)
}

struct Draft {
    plan: TargetJob,

    run: RunId,
    deadline: std::time::Instant,
    history: Option<WorkloadHistory>,
    warnings: Vec<Diagnostic>,
}

struct Prepared {
    plan: TargetJob,

    run: RunId,
    report: File,
    input: String,
    deadline: std::time::Instant,
    history: Option<WorkloadHistory>,
    warnings: Vec<Diagnostic>,
}

struct Active {
    prepared: Prepared,
    job: fastgate_queue::jobs::lifecycle::AdmittedJob,
    started: Box<fastgate_queue::Started>,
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
    history: Option<WorkloadHistory>,
    whole_workload: bool,
    retired: RetiredJob,
    grant_memory: u64,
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
        outcome.map(|(outcome, _)| outcome)
    }

    fn packet(self, driver: &Driver<'_, '_>, target: &str) -> Result<LeafOutcome, Failure> {
        let ctx = driver.ctx;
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
        let measured = self.measure();
        let result = reports::Packet::read(
            self.report,
            (&self.run, target),
            exit,
            self.warnings,
            receipt.temp.clone(),
            receipt.cap_at_peak,
        );
        let job = self.retired.finish(reports::verdict(&result))?;
        let packet = result?;
        packet.observe(ctx);
        record_verified(self.history, self.whole_workload, measured, &job, &packet);
        if packet.has_target() {
            Ok(LeafOutcome::Report(packet))
        } else {
            packet.render(ctx.json).map(LeafOutcome::Abort)
        }
    }
}

impl Leaf {
    fn measure(&self) -> Option<MeasuredRun> {
        MeasuredRun::exited_at_kernel_peak(self.retired.finished())
            .or_else(|| MeasuredRun::exited(self.retired.finished()))
    }
}

fn record_verified(
    history: Option<WorkloadHistory>,
    whole_workload: bool,
    measured: Option<MeasuredRun>,
    job: &fastgate_queue::jobs::lifecycle::Job,
    packet: &reports::Packet,
) {
    let (Some(measured), Some(Verdict::Pass), 0) = (measured, job.result(), packet.exit) else {
        return;
    };
    if let Some(history) = history
        && (whole_workload || packet.worker.document["cases"]["selected"] == 1)
    {
        let _ = history.record_pass(measured);
    }
}
