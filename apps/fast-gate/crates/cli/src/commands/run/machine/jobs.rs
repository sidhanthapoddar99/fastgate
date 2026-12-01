//! Dispatch the ready jobs of a selected invocation through their own leases.

mod cache;
mod parallel;
mod reports;
mod staging;

use super::{Ctx, Ended, Failure, Home, Launch, Outcome, Picked, Queue, RunId, Work};
use super::{
    fault, finish, output_fault, queue_fault, request, reserve_prepare_cache, sample_peaks,
};
use crate::frame::{LogDirectory, TargetJob, WorkerPlan};
use crate::frame::{emit, worker::Recipe};
use fast_gate_config::{JobId, RunKind};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::TOOL_WIDTH_ENV_NAMES;
use fast_gate_queue::history::{MeasuredRun, WorkloadHistory};
use fast_gate_queue::jobs::invocation::Close;
use fast_gate_queue::jobs::lifecycle::Verdict;
use fast_gate_queue::launch::{HandoffWait, Interrupt, RetiredJob, StartWait};
use fast_gate_queue::model::Registration;
use fast_gate_queue::store::JobLedger;
use fast_gate_run::session::graph::Graph;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, sync::Mutex};

fn digest(work: &Work<'_>, value: &impl serde::Serialize) -> Option<String> {
    let value = serde_json::to_value(value).ok()?;
    let redactor = fast_gate_run::session::run_redactor(&work.loaded.config, work.filter);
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

fn workload(work: &Work<'_>, name: &str, plan: &TargetJob) -> Option<String> {
    if let Some(crate::frame::worker::StagingJob::Produce { steps, .. }) = plan.staging.as_deref() {
        return staging::plan_digest(work, &plan.target, steps);
    }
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
        RunKind::Nextest(_) | RunKind::CargoTest(_) => match work.filter {
            Some(fast_gate_run::contract::Filter::Case(case)) => &case.0,
            _ => return None,
        },
        _ => return None,
    };
    digest(work, &[case])
}

pub(super) struct Selection<'a> {
    graph: Graph<Registration>,
    prepare: Vec<Preparation<'a>>,
}

enum Preparation<'a> {
    Audit(staging::Candidate<'a>, staging::proof::Audit),
    Shared(staging::Candidate<'a>, staging::proof::Verified),
}

pub(super) enum Refusal {
    Serial(String),
    Local(String),
}

pub(super) fn select<'a>(home: &Home, work: &'a Work<'_>) -> Result<Selection<'a>, Refusal> {
    let config = &work.loaded.config;
    let graph = selected_graph(work).map_err(Refusal::Serial)?;
    if has_external(config, &work.picked.targets, &graph) {
        return Err(Refusal::Serial(
            "serial execution preserves the shared external resources".into(),
        ));
    }
    let candidates = staging::Candidate::select(config, &graph).map_err(Refusal::Serial)?;
    for candidate in &candidates {
        if let Some(reason) = shared_step_write(config, &candidate.plan) {
            return Err(Refusal::Serial(reason));
        }
    }
    let without_proof = |why| {
        if verify_serial_recipe(work).is_err() {
            Refusal::Local(why)
        } else {
            Refusal::Serial(why)
        }
    };
    if !candidates.is_empty() && !fast_gate_process::sandbox::pathname_socket_rules() {
        return Err(without_proof(
            "shared preparation requires Landlock RESOLVE_UNIX".into(),
        ));
    }
    let prepare = candidates
        .into_iter()
        .map(|candidate| {
            if work.prepare_audit {
                let proof =
                    staging::proof::Audit::begin(home, work, &candidate).map_err(|failure| {
                        Refusal::Serial(
                            failure
                                .0
                                .iter()
                                .map(|diag| diag.cause.as_str())
                                .collect::<Vec<_>>()
                                .join(". "),
                        )
                    })?;
                return Ok(Preparation::Audit(candidate, proof));
            }
            let proof = staging::proof::verified(home, work, &candidate).ok_or_else(|| {
                without_proof(format!(
                    "shared preparation needs `{}` to verify this producer plan",
                    audit_command(work)
                ))
            })?;
            Ok(Preparation::Shared(candidate, proof))
        })
        .collect::<Result<_, _>>()?;
    Ok(Selection { graph, prepare })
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
    fast_gate_run::session::graph::verify_serial_recipe(
        &work.loaded.config.graph,
        &work.picked.targets,
        None,
        work.filter,
    )?;
    Ok(())
}

pub(super) fn local_prepares(work: &Work<'_>) -> Result<Selection<'static>, Failure> {
    let mut graph = selected_graph(work).map_err(fault)?;
    graph
        .prepare_in_leaves()
        .map_err(|_| fault("the selection could not prepare locally"))?;
    Ok(Selection {
        graph,
        prepare: Vec::new(),
    })
}

fn audit_command(work: &Work<'_>) -> String {
    let targets = work
        .picked
        .targets
        .iter()
        .map(|name| super::super::quote(name));
    let mut cmd = std::iter::once("fast-gate audit".into())
        .chain(targets)
        .chain(["--prepare".into()])
        .collect::<Vec<_>>();
    if let Some(fast_gate_run::contract::Filter::Case(case)) = work.filter {
        let redactor = fast_gate_run::session::run_redactor(&work.loaded.config, work.filter);
        cmd.extend([
            "--case".into(),
            super::super::quote(&redactor.apply(&case.0)),
        ]);
    }
    let mut command = cmd.join(" ");
    if let Some(options) = work.rerun.strip_prefix("fast-gate run") {
        let redactor = fast_gate_run::session::run_redactor(&work.loaded.config, work.filter);
        command.push_str(&redactor.apply(options));
    }
    command
}

fn has_external(
    config: &fast_gate_config::Config,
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

fn shared_step_write(config: &fast_gate_config::Config, plan: &staging::Plan) -> Option<String> {
    // Step outputs are resolved relative to the checkout or its external roots.
    // The funded root is separately declared and has no StepPath spelling.
    plan.steps.iter().find_map(|name| {
        let output = config.steps[name].outputs.first()?;
        Some(format!(
            "serial execution preserves prepare step `{name}` output `{}` outside the generation",
            output.glob
        ))
    })
}

pub(super) fn dispatch(
    ctx: &Ctx<'_>,
    home: &Home,
    queue: &Queue,
    warnings: Vec<Diagnostic>,
    work: &Work<'_>,
    selection: Selection<'_>,
) -> Result<Dispatch, Failure> {
    let interrupt = Interrupt::catch().map_err(output_fault)?;
    let ledger = queue.store.activate_jobs()?;
    let ledger = if !selection.prepare.is_empty() {
        ledger.activate_outputs()?
    } else if queue.child_memory_budget().is_none() {
        ledger.outputs_for_outer_run()?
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
    let handoff_waits = Mutex::default();
    let driver = Driver {
        recipe: Recipe::new(work.loaded, &queue.limits),
        ctx,
        home,
        queue: &queue,
        ledger: &ledger,
        invocation: &invocation,
        interrupt: &interrupt,
        work,
        handoff_waits: &handoff_waits,
    };
    let outcome = driver.run(selection, warnings);
    let settled = match outcome {
        Ok(Delivery::RetryPrepare(warnings)) if interrupt.requested() => Ok(Outcome::supervised(
            emit::failed(ctx.json, "run", &warnings, 130),
        )),
        Ok(Delivery::RetryPrepare(warnings)) => return Ok(Dispatch::RetryPrepare(warnings)),
        Ok(Delivery::Complete(outcome)) => {
            let exit = if interrupt.requested() { 130 } else { 3 };
            match ledger.drain_invocation(&invocation) {
                Ok(()) if exit == 130 => record_status(ctx, outcome, exit, None),
                Ok(()) => Ok(outcome),
                Err(diag) => {
                    driver.close("the queue could not verify invocation retirement");
                    record_status(ctx, outcome, exit, Some(*diag))
                }
            }
        }
        Ok(Delivery::PerPart(warnings)) if !interrupt.requested() => {
            ledger.drain_invocation(&invocation)?;
            drop(_signal_fence);
            drop(interrupt);
            super::serial(ctx, home, &queue, warnings.clone(), work).map_err(|mut failure| {
                failure.0.splice(0..0, warnings);
                failure
            })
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
                Delivery::RetryPrepare(_) => unreachable!("retry already handled"),
                Delivery::PerPart(_) => unreachable!("the fallback was already handled"),
            })
        }
    }?;
    let waits = handoff_waits
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    super::with_handoff_waits(ctx, settled, waits)
        .map(|outcome| Dispatch::Finished(Box::new(outcome)))
}

pub(super) enum Dispatch {
    Finished(Box<Outcome>),
    RetryPrepare(Vec<Diagnostic>),
}

fn record_status(
    ctx: &Ctx<'_>,
    outcome: Outcome,
    exit: u8,
    diag: Option<Diagnostic>,
) -> Result<Outcome, Failure> {
    let mut printed = emit::result(ctx.json, "run", Ok(outcome));
    printed.exit = exit;
    if ctx.json {
        let mut doc: serde_json::Value =
            serde_json::from_str(&printed.stdout).map_err(output_fault)?;
        doc["ok"] = false.into();
        doc["exit_code"] = exit.into();
        reports::append_warnings(&mut doc, &mut printed.stderr, diag.into_iter().collect())?;
        printed.stdout = emit::bounded_json(&doc, emit::JOB_REPORT_LIMIT).map_err(output_fault)?;
        printed.stderr.clear();
    } else if let Some(diag) = diag {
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
    handoff_waits: &'a Mutex<BTreeMap<RunId, HandoffWait>>,
}

enum Delivery {
    Complete(Outcome),
    Incomplete(Outcome),
    RetryPrepare(Vec<Diagnostic>),
    PerPart(Vec<Diagnostic>),
}

impl Driver<'_, '_> {
    fn run(
        &self,
        selection: Selection<'_>,
        warnings: Vec<Diagnostic>,
    ) -> Result<Delivery, Failure> {
        let targets = &self.work.picked.targets;
        if self.work.prepare_audit {
            return self
                .audit_prepare(selection, warnings)
                .map(Delivery::Complete);
        }
        if let [target] = targets.as_slice()
            && selection.prepare.is_empty()
            && self.parts(target).is_none()
        {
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
        // A graph leaf has one registered ticket. Cache retries need a replacement ticket.
        self.parallel(selection, warnings)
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
        warnings: Vec<Diagnostic>,
    ) -> Result<Option<LeafOutcome>, Failure> {
        let plan = TargetJob {
            selection: self.work.picked.targets.clone(),
            target: target.into(),
            part: None,
            staging: None,
            registration: self.invocation.clone(),
            invocation: self.invocation.clone(),
            logs,
        };
        let (request, draft) = self.draft(plan, run, u32::MAX, warnings)?;
        let prepared = self.register(draft)?;
        let ready = self.ledger.ready_job(&prepared.run, self.invocation)?;
        let job = self
            .queue
            .admit_job_observed(request, &ready, self.interrupt, &mut |verdict| {
                self.ctx
                    .admission
                    .observe_in(self.queue, &prepared.run, target, verdict);
            })
            .map_err(queue_fault)?;
        let picked = Picked {
            targets: vec![target.into()],
            header: self.work.picked.header.clone(),
            left_out: self.work.picked.left_out.clone(),
            selection: None,
            base: self.work.picked.base.clone(),
            reasons: Default::default(),
        };
        let work = Work {
            picked: &picked,
            run_id: prepared.run.as_str(),
            ..*self.work
        };
        let mut admitted = Some(job);
        match cache::attempt(
            self,
            &work,
            &prepared.plan,
            &prepared.input,
            prepared.deadline,
            &mut admitted,
        )? {
            cache::Attempt::Report(outcome) => return Ok(Some(*outcome)),
            cache::Attempt::RetryOrdinary => return Ok(None),
            cache::Attempt::Ordinary => {}
        }
        let job = admitted.expect("an uncached job retains its admitted lease");
        match self.start(prepared, job)? {
            Launching::Started(active) => self.retire(active)?.packet(self.ctx, target).map(Some),
            Launching::NotRun => Err(Diagnostic::error(
                &code::CANCELLED,
                "the job was cancelled before launch",
            )
            .into()),
        }
    }

    fn draft(
        &self,
        plan: TargetJob,
        run: RunId,
        threads_max: u32,
        mut warnings: Vec<Diagnostic>,
    ) -> Result<(fast_gate_queue::Request, Draft), Failure> {
        let name = plan.part.as_ref().unwrap_or(&plan.target);
        let picked = Picked {
            targets: vec![name.clone()],
            header: self.work.picked.header.clone(),
            left_out: self.work.picked.left_out.clone(),
            selection: None,
            base: self.work.picked.base.clone(),
            reasons: Default::default(),
        };
        let work = Work {
            picked: &picked,
            run_id: run.as_str(),
            ..*self.work
        };
        let timeout = work.loaded.config.runs[name].timeout;
        let timeout = match plan.staging.as_deref() {
            Some(crate::frame::worker::StagingJob::Produce { steps, .. }) => {
                let producer = steps
                    .iter()
                    .map(|step| work.loaded.config.steps[step].timeout)
                    .fold(
                        std::time::Duration::ZERO,
                        std::time::Duration::saturating_add,
                    );
                timeout.max(producer)
            }
            _ => timeout,
        };
        let deadline = StartWait::deadline_after(timeout)?;
        let timing_key = match (&plan.part, plan.staging.as_deref()) {
            (Some(part), Some(crate::frame::worker::StagingJob::Read { .. })) => {
                Some(format!("run:published-part:{}::{part}", plan.target))
            }
            (Some(part), _) => Some(format!("run:part:{}::{part}", plan.target)),
            (None, Some(crate::frame::worker::StagingJob::Read { .. })) => {
                Some(format!("run:published-target:{}", plan.target))
            }
            (_, Some(crate::frame::worker::StagingJob::Produce { .. })) => {
                Some(format!("run:prepare:{}", plan.target))
            }
            _ => None,
        };
        let key = if work.prepare_audit {
            None
        } else {
            workload(&work, name, &plan)
        };
        let (mut request, history) = request(self.queue, &work, timing_key, key, &mut warnings)?;
        if !matches!(
            plan.staging.as_deref(),
            Some(crate::frame::worker::StagingJob::Read { .. })
        ) {
            reserve_prepare_cache(&mut request, &work, std::slice::from_ref(&plan.target))?;
        }
        request.ask.threads_max = threads_max;
        let width = if matches!(
            plan.staging.as_deref(),
            Some(crate::frame::worker::StagingJob::Produce { .. })
        ) {
            None
        } else {
            work.loaded.config.runs[name].kind.command_width()
        };
        if let Some(width) = width {
            request.ask.threads_min = width;
            request.ask.threads_max = width;
            if let Some(estimate) = history.as_ref().and_then(WorkloadHistory::estimate) {
                self.queue
                    .raise_memory_from_history(&mut request, estimate.memory)
                    .map_err(queue_fault)?;
            }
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
        if self
            .queue
            .disk_policy(&request.worktree)?
            .is_some_and(|policy| policy.needs_reclamation())
        {
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut warnings);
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
        mut job: fast_gate_queue::jobs::lifecycle::AdmittedJob,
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
        let args = crate::frame::worker_args_with(
            &WorkerPlan::Target(prepared.plan.clone()),
            channel
                .as_ref()
                .map(crate::frame::events::worker::Channel::address),
        )
        .map_err(output_fault)?;
        let writer = prepared.report.try_clone().map_err(output_fault)?;
        let start = job.launch(&prepared.input, &args, |cmd| {
            cmd.stdout(writer);
            if self.ctx.json {
                cmd.stderr(std::process::Stdio::null());
            }
        })?;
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
        if let Some(mut wait) = receipt.handoff_wait.clone() {
            let redactor =
                fast_gate_run::session::run_redactor(&self.work.loaded.config, self.work.filter);
            wait.reason = redactor.apply(&wait.reason);
            self.handoff_waits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(prepared.run.clone(), wait);
        }
        if matches!(receipt.ended, Ended::Retired(_)) {
            if let Some(history) = &prepared.history {
                history.invalidate()?;
            }
            fast_gate_run::folder::Scratch::sweep_only(self.home.root(), &mut prepared.warnings);
        }
        let name = prepared.plan.part.as_ref().unwrap_or(&prepared.plan.target);
        let whole_command = work.filter.is_none()
            && matches!(work.loaded.config.runs[name].kind, RunKind::Command { .. });
        Ok(Leaf {
            run: prepared.run,
            target: prepared.plan.target,
            part: prepared.plan.part,
            report: prepared.report,
            history: prepared.history,
            whole_command,
            retired,
            interrupted: self.interrupt.requested(),
            warnings: prepared.warnings,
            peak: peaks[0],
        })
    }
}

fn leaf_width(run: &fast_gate_config::Run) -> u32 {
    let max = match &run.kind {
        RunKind::Command { .. } => return 1,
        RunKind::CargoTest(test) => test.threads,
        RunKind::Nextest(test) => test.threads,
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
    history: Option<WorkloadHistory>,
    whole_command: bool,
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
            receipt.temp.clone(),
            receipt.cap_at_peak,
        );
        let measured = MeasuredRun::exited(receipt);
        let job = self.retired.finish(reports::verdict(&result))?;
        let packet = result?;
        packet.observe(ctx);
        record_verified(self.history, self.whole_command, measured, &job, &packet);
        if packet.has_target() {
            Ok(LeafOutcome::Report(packet))
        } else {
            packet.render(ctx.json).map(LeafOutcome::Abort)
        }
    }
}

fn record_verified(
    history: Option<WorkloadHistory>,
    whole_command: bool,
    measured: Option<MeasuredRun>,
    job: &fast_gate_queue::jobs::lifecycle::Job,
    packet: &reports::Packet,
) {
    if let (Some(history), Some(measured), Some(Verdict::Pass)) = (history, measured, job.result())
        && packet.exit == 0
        && (whole_command || packet.worker.document["cases"]["selected"] == 1)
    {
        let _ = history.record_pass(measured, None);
    }
}
