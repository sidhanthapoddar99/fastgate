//! Drive the selected graph's exact ready tickets through verified retirement.

mod report;

use super::{
    Delivery, Driver, Launching, Leaf, Preparation, Prepared, Selection, fault, leaf_width,
    output_fault, reports, staging,
};
use crate::frame::{LogDirectory, TargetJob};
use fast_gate_config::JobId;
use fast_gate_diag::{Diagnostic, codes::queue as code};
use fast_gate_queue::jobs::{
    invocation::Close,
    lifecycle::{AdmittedJob, Verdict},
};
use fast_gate_queue::model::Registration;
use fast_gate_queue::{Ended, JobAdmission, QueuedJob, Request, RunId};
use fast_gate_run::folder::Folder;
use fast_gate_run::session::{
    PrepareMode, StopReason,
    graph::{Completion, Graph, Observation, State},
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::Failure;

struct Pending {
    ticket: QueuedJob,
    plan: Prepared,
    check_at: Instant,
}

enum Settled {
    Prepared(Box<staging::Published>),
    StageComplete,
    MountChanged(std::path::PathBuf),
    Judged(Box<reports::Packet>),
    NotRun(String),
    Expired,
    Blocked(JobId),
    Stopped(String),
    Unjudged(Failure),
}

impl Settled {
    fn without_exec(reason: String) -> Self {
        if reason.ends_with("the admission deadline expired")
            || reason.starts_with("the start deadline expired")
        {
            Self::Expired
        } else {
            Self::NotRun(reason)
        }
    }

    fn completion(&self) -> Completion {
        match self {
            Self::Prepared(_) | Self::StageComplete => Completion::Passed,
            Self::Judged(packet) if packet.exit == 0 => Completion::Passed,
            Self::Judged(packet) if packet.filter_missed() => Completion::Filtered,
            Self::Judged(packet) => match &packet.worker.evidence {
                Some(evidence) if packet.exit == 1 => {
                    Completion::Failed(evidence.reason.unwrap_or_else(|| {
                        if packet.worker.document["cases"]["failed"]
                            .as_u64()
                            .is_some_and(|count| count > 0)
                        {
                            StopReason::CaseFailure
                        } else {
                            StopReason::BuildFailure
                        }
                    }))
                }
                _ => Completion::Unjudged,
            },
            Self::Unjudged(_) | Self::MountChanged(_) => Completion::Unjudged,
            Self::NotRun(_) | Self::Expired | Self::Blocked(_) => Completion::NotRun,
            Self::Stopped(_) => Completion::Stopped,
        }
    }
}

struct Batch {
    graph: Graph<Registration>,
    frozen: BTreeMap<JobId, (Request, Prepared)>,
    stage: Option<staging::Group>,
    steps: Vec<Value>,
    registrations: BTreeMap<JobId, Registration>,
    waiting: BTreeMap<JobId, Pending>,
    results: BTreeMap<JobId, Settled>,
    report_bytes: usize,
    publication: Publication,
}

enum Publication {
    Complete,
    Incomplete {
        id: JobId,
        expired: bool,
        failure: Failure,
    },
}

impl Driver<'_, '_> {
    pub(super) fn audit_prepare(
        &self,
        selection: Selection<'_>,
        dir: &Folder,
        warnings: Vec<Diagnostic>,
    ) -> Result<super::Outcome, Failure> {
        let Selection { mut graph, prepare } = selection;
        let Some(Preparation::Audit(prepare, proof)) = prepare else {
            return Err(fault("the selection has no shared preparation"));
        };
        let target = prepare.target;
        graph
            .group_prepares()
            .map_err(|_| fault("the graph could not group its prepare jobs"))?;
        let ids = graph
            .nodes()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let stage = staging::Group::new(self.invocation, prepare, PrepareMode::Audit, &ids);
        let mut jobs = self.freeze(&ids, dir, Some(&stage))?;
        stage.declare(self, &mut jobs)?;
        let (request, prepared) = jobs
            .remove(&JobId::Prepare)
            .ok_or_else(|| fault("the prepare audit has no frozen producer"))?;
        let result = self.record_prepare(&stage, request, prepared);
        self.ledger.close_invocation(
            self.invocation,
            Close::Stop("the prepare audit runs only the producer".into()),
        )?;
        let retired = stage.retire(self, jobs.into_values().map(|(_, job)| job.run));
        let steps = match (result, retired) {
            (Ok(steps), Ok(())) => steps,
            (Err(mut proof), Err(retirement)) => {
                proof.0.extend(retirement.0);
                return Err(proof);
            }
            (Err(fault), _) | (_, Err(fault)) => return Err(fault),
        };
        proof.save()?;
        Ok(super::Outcome::new()
            .text(format!(
                "fast-gate audit {target} verified the prepare mount boundary\nlog: {}\n",
                dir.path().display()
            ))
            .field("target", target)
            .field("log", dir.path())
            .field("run_id", self.work.run_id)
            .field("steps", steps)
            .diagnostics(warnings))
    }

    fn record_prepare(
        &self,
        stage: &staging::Group,
        request: Request,
        prepared: Prepared,
    ) -> Result<Vec<Value>, Failure> {
        let ready = self.ledger.ready_job(&prepared.run, self.invocation)?;
        let mut waiting =
            self.queue
                .submit_job_with_outputs(request, &ready, stage.uses(&JobId::Prepare))?;
        let registration = waiting.registration().clone();
        let job = loop {
            match waiting.poll_observed(self.interrupt)? {
                JobAdmission::Waiting {
                    job,
                    retry_after,
                    reason,
                } => {
                    self.ctx
                        .admission
                        .observe(&registration.run, &prepared.plan.target, &reason);
                    waiting = job;
                    thread::sleep(retry_after);
                }
                JobAdmission::NotRun(_) => return Err(fault("the prepare audit did not start")),
                JobAdmission::Granted(job) if job.grant().registration == registration => {
                    break job;
                }
                JobAdmission::Granted(_) => {
                    return Err(fault("the queue granted a different prepare audit"));
                }
            }
        };
        let writer = stage
            .writer(&JobId::Prepare)
            .ok_or_else(|| fault("the prepare audit has no declared output"))?;
        let output = job.fund_output(&writer.generation)?;
        let Launching::Started(active) = self.start(prepared, job)? else {
            return Err(fault("the prepare audit did not launch"));
        };
        writer.audit(self.retire(active)?, &output)
    }

    pub(super) fn parallel(
        &self,
        selection: Selection<'_>,
        dir: &Folder,
        warnings: Vec<Diagnostic>,
    ) -> Result<Delivery, Failure> {
        let started = Instant::now();
        let Selection { mut graph, prepare } = selection;
        let (prepare, _proof) = match prepare {
            Some(Preparation::Shared(candidate, proof)) => (Some(candidate), Some(proof)),
            Some(Preparation::Audit(_, _)) => {
                return Err(fault("an audit cannot dispatch shared readers"));
            }
            None => (None, None),
        };
        if prepare.is_some() {
            graph
                .group_prepares()
                .map_err(|_| fault("the graph could not group its prepare jobs"))?;
        }
        let ids = graph
            .nodes()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let stage = prepare
            .map(|prepare| staging::Group::new(self.invocation, prepare, PrepareMode::Run, &ids));
        let mut frozen = self.freeze(&ids, dir, stage.as_ref())?;
        if let Some(stage) = &stage {
            stage.declare(self, &mut frozen)?;
        }
        let mut batch = Batch {
            graph,
            frozen,
            stage,
            steps: Vec::new(),
            registrations: BTreeMap::new(),
            waiting: BTreeMap::new(),
            results: BTreeMap::new(),
            report_bytes: 0,
            publication: Publication::Complete,
        };
        self.drive(&mut batch)?;
        let mut warnings = warnings;
        if let Some(Settled::MountChanged(log)) = batch.results.get(&JobId::Prepare) {
            self.ledger.close_invocation(
                self.invocation,
                Close::Stop("the prepare mount tree changed".into()),
            )?;
            let stage = batch
                .stage
                .take()
                .expect("a shared prepare has a generation");
            stage.retire(
                self,
                batch.frozen.values().map(|(_, plan)| plan.run.clone()),
            )?;
            self.ledger.drain_invocation(self.invocation)?;
            warnings.push(
                Diagnostic::warning(
                    &fast_gate_diag::codes::run::SERIAL_PARTS,
                    "the shared prepare mount tree changed, so the parts will prepare separately",
                )
                .note(format!("See the step log at {}", log.display())),
            );
            return Ok(Delivery::RetryPrepare(warnings));
        }
        let producer = batch.stage.as_ref().map(|stage| stage.target.clone());
        if let Some(stage) = batch.stage.take()
            && let Err(failure) = stage.retire(
                self,
                batch.frozen.values().map(|(_, plan)| plan.run.clone()),
            )
        {
            warnings.extend(failure.0);
        }
        self.reconcile_publication(&mut batch)?;
        report::render_selection(
            self,
            dir,
            batch,
            warnings,
            started.elapsed(),
            producer.as_deref(),
        )
    }

    fn freeze(
        &self,
        ids: &BTreeMap<JobId, RunId>,
        dir: &Folder,
        stage: Option<&staging::Group>,
    ) -> Result<BTreeMap<JobId, (Request, Prepared)>, Failure> {
        let mut plans = BTreeMap::new();
        for (id, run) in ids {
            let (target, part) = match id {
                JobId::Prepare => {
                    let stage =
                        stage.ok_or_else(|| fault("the producer has no declared output"))?;
                    (&stage.target, None)
                }
                JobId::Target(name) => (name, None),
                JobId::Part { parent, name } => (parent, Some(name.clone())),
                JobId::Step(_) => {
                    return Err(fault("the graph selected an ungrouped prepare step"));
                }
            };
            let plan = TargetJob {
                selection: self.work.picked.targets.clone(),
                target: target.clone(),
                part,
                staging: stage.and_then(|stage| stage.assignment(id)),
                registration: self.invocation.clone(),
                invocation: self.invocation.clone(),
                logs: LogDirectory::Invocation(dir.identity()),
            };
            let width = match id {
                JobId::Prepare => 1,
                _ => {
                    leaf_width(&self.work.loaded.config.runs[plan.part.as_ref().unwrap_or(target)])
                }
            };
            let job = self.register(plan, run.clone(), width, Vec::new())?;
            plans.insert(id.clone(), job);
        }
        Ok(plans)
    }

    fn publish(&self, batch: &mut Batch) -> Result<(), Failure> {
        let stage_pending = batch
            .stage
            .as_ref()
            .is_some_and(staging::Group::awaits_publication);
        let result = batch.graph.submit_ready_where(
            |id| !stage_pending || *id == JobId::Prepare,
            |id| {
                let (request, plan) = batch
                    .frozen
                    .get(id)
                    .ok_or_else(|| fault("the ready node has no frozen job"))?;
                let ready = self.ledger.ready_job(&plan.run, self.invocation)?;
                let uses = batch
                    .stage
                    .as_ref()
                    .map(|stage| stage.uses(id))
                    .unwrap_or_default();
                let ticket = self
                    .queue
                    .submit_job_with_outputs(request.clone(), &ready, uses)?;
                let registration = ticket.registration().clone();
                let (_, plan) = batch.frozen.remove(id).expect("a frozen job");
                batch.registrations.insert(id.clone(), registration.clone());
                batch.waiting.insert(
                    id.clone(),
                    Pending {
                        ticket,
                        plan,
                        check_at: Instant::now(),
                    },
                );
                Ok(registration)
            },
        );
        if let Err((id, failure)) = result {
            if let Some(registration) = self.ledger.fence_refused_publication(self.invocation)? {
                self.observe_failure(batch, registration)?;
            }
            let expired = batch.graph.stopped().is_none()
                && !self.interrupt.requested()
                && batch
                    .frozen
                    .get(&id)
                    .is_some_and(|(_, plan)| Instant::now() >= plan.deadline);
            batch
                .graph
                .reject_submission(&id)
                .map_err(|_| fault("the refused publication was not pending"))?;
            batch.publication = Publication::Incomplete {
                id,
                expired,
                failure,
            };
        }
        Ok(())
    }

    fn reconcile_publication(&self, batch: &mut Batch) -> Result<(), Failure> {
        let Publication::Incomplete {
            id,
            expired,
            failure,
        } = &mut batch.publication
        else {
            return Ok(());
        };
        let _ = self.ledger.drain_invocation(self.invocation);
        let plan = &batch.frozen[id].1;
        let verdict = self.ledger.job(&plan.run, self.invocation);
        let result = match verdict.as_ref().ok().and_then(|job| job.result()) {
            Some(Verdict::NotRun(_)) if *expired => Settled::Expired,
            Some(Verdict::NotRun(why)) => Settled::NotRun(why.clone()),
            _ => Settled::Unjudged(Failure(std::mem::take(&mut failure.0))),
        };
        batch.results.insert(id.clone(), result);
        Ok(())
    }

    fn drive(&self, batch: &mut Batch) -> Result<(), Failure> {
        thread::scope(|scope| {
            let (send, receive) = mpsc::channel();
            self.drive_until_settled(batch, &receive, |id, prepared, job, writer| {
                let send = send.clone();
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.run_leaf(prepared, job, writer)
                        }))
                        .unwrap_or_else(|_| Err(fault("a job supervisor panicked")));
                        let _ = send.send((id, result));
                    })
                    .map_err(output_fault)?;
                Ok(())
            })
            .inspect_err(|_| {
                // Commit the fence before the scope joins any running workers.
                let _ = self.ledger.close_invocation(
                    self.invocation,
                    Close::Stop("a job could not be verified".into()),
                );
            })
        })
    }

    fn drive_until_settled(
        &self,
        batch: &mut Batch,
        receive: &mpsc::Receiver<(JobId, Result<Settled, Failure>)>,
        mut launch: impl FnMut(
            JobId,
            Prepared,
            AdmittedJob,
            Option<staging::WriterPlan>,
        ) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        loop {
            self.observe_trigger(batch)?;
            for (id, result) in receive.try_iter() {
                self.settle_grant(batch, id, result.unwrap_or_else(Settled::Unjudged))?;
            }
            if matches!(
                batch.results.get(&JobId::Prepare),
                Some(Settled::MountChanged(_))
            ) {
                return Ok(());
            }
            self.publish(batch)?;
            self.poll_tickets(batch, &mut launch)?;
            if batch.results.len() == batch.registrations.len() {
                return Ok(());
            }
            if let Ok((id, result)) = receive.recv_timeout(batch.next_poll()) {
                self.settle_grant(batch, id, result.unwrap_or_else(Settled::Unjudged))?;
            }
        }
    }

    fn poll_tickets(
        &self,
        batch: &mut Batch,
        launch: &mut impl FnMut(
            JobId,
            Prepared,
            AdmittedJob,
            Option<staging::WriterPlan>,
        ) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let waiting = std::mem::take(&mut batch.waiting);
        for (id, mut pending) in waiting {
            if pending.check_at > Instant::now() {
                batch.waiting.insert(id, pending);
                continue;
            }
            let admission = match pending.ticket.poll_observed(self.interrupt) {
                Ok(admission) => admission,
                Err(error) => {
                    self.settle(batch, id, Settled::Unjudged(error.into()))?;
                    continue;
                }
            };
            match admission {
                JobAdmission::Waiting {
                    job,
                    retry_after,
                    reason,
                } => {
                    let target = pending
                        .plan
                        .plan
                        .part
                        .as_deref()
                        .unwrap_or(&pending.plan.plan.target);
                    self.ctx
                        .admission
                        .observe(&job.registration().run, target, &reason);
                    pending.ticket = job;
                    pending.check_at = Instant::now() + retry_after;
                    batch.waiting.insert(id, pending);
                }
                JobAdmission::Granted(job) => {
                    if job.grant().registration != batch.registrations[&id] {
                        return Err(fault("the queue granted a different job registration"));
                    }
                    let writer = if let Some(stage) = &mut batch.stage {
                        stage.reader_granted(&batch.registrations[&id])?;
                        stage.writer(&id)
                    } else {
                        None
                    };
                    launch(id, pending.plan, job, writer)?;
                }
                JobAdmission::NotRun(job) => {
                    if job.invocation() != self.invocation
                        || job.id() != &batch.registrations[&id].run
                    {
                        return Err(fault("the queue settled a different job registration"));
                    }
                    let Some(Verdict::NotRun(reason)) = job.result() else {
                        return Err(fault("the closed ticket supplied no verdict"));
                    };
                    if let Some(stage) = &mut batch.stage {
                        stage.reader_not_run(job.id())?;
                    }
                    self.settle(batch, id, Settled::without_exec(reason.clone()))?;
                }
            }
        }
        Ok(())
    }

    fn run_leaf(
        &self,
        prepared: Prepared,
        job: AdmittedJob,
        writer: Option<staging::WriterPlan>,
    ) -> Result<Settled, Failure> {
        let registration = job.grant().registration;
        let output = writer
            .map(|writer| {
                let output = job.fund_output(&writer.generation)?;
                Ok::<_, Failure>((writer, output))
            })
            .transpose()?;
        let Launching::Started(active) = self.start(prepared, job)? else {
            return Ok(Settled::NotRun("cancelled before launch".into()));
        };
        let leaf = self.retire(active)?;
        if let Some((writer, output)) = output
            && !matches!(leaf.retired.finished().ended, Ended::Cancelled(_))
        {
            return writer
                .publish(leaf, output, &registration, self)
                .map(|publication| match publication {
                    staging::Publication::Verified(stage) => Settled::Prepared(stage),
                    staging::Publication::MountChanged(log) => Settled::MountChanged(log),
                });
        }
        leaf.settled()
    }

    fn settle_grant(&self, batch: &mut Batch, id: JobId, result: Settled) -> Result<(), Failure> {
        let result = if let Some(stage) = &mut batch.stage {
            match result {
                Settled::Prepared(published) => {
                    batch.steps = stage.published(*published)?;
                    Settled::StageComplete
                }
                Settled::Judged(_)
                | Settled::NotRun(_)
                | Settled::Expired
                | Settled::Stopped(_) => {
                    stage.reader_retired(&batch.registrations[&id])?;
                    result
                }
                Settled::Unjudged(_) => {
                    let registration = &batch.registrations[&id];
                    if self
                        .ledger
                        .job(&registration.run, self.invocation)?
                        .result()
                        .is_some()
                    {
                        stage.reader_retired(registration)?;
                    }
                    result
                }
                _ => result,
            }
        } else {
            result
        };
        self.settle(batch, id, result)
    }

    fn observe_trigger(&self, batch: &mut Batch) -> Result<(), Failure> {
        if batch.graph.stopped().is_some() {
            return Ok(());
        }
        if let Some(registration) = self.ledger.failure_trigger(self.invocation)? {
            self.observe_failure(batch, registration)?;
        }
        Ok(())
    }

    fn observe_failure(
        &self,
        batch: &mut Batch,
        registration: Registration,
    ) -> Result<(), Failure> {
        let id = batch
            .registrations
            .iter()
            .find_map(|(id, handle)| (*handle == registration).then(|| id.clone()))
            .ok_or_else(|| fault("the fail-fast fence names a different job registration"))?;
        batch
            .graph
            .observe(&id, registration, Observation::CaseFailed)
            .map_err(|_| fault("the failing job had already settled"))?;
        Ok(())
    }

    fn settle(&self, batch: &mut Batch, id: JobId, result: Settled) -> Result<(), Failure> {
        self.observe_trigger(batch)?;
        let result = batch.retain_report(result);
        let completed = Observation::Finished(result.completion());
        let close = batch
            .graph
            .observe(&id, batch.registrations[&id].clone(), completed)
            .map_err(|_| fault("received a result for a job that was not active"))?;
        if let Some(reason) = close {
            self.ledger
                .close_invocation(self.invocation, Close::Stop(format!("{id:?}: {reason:?}")))?;
        }
        batch.results.insert(id, result);
        Ok(())
    }
}

impl Batch {
    fn retain_report(&mut self, result: Settled) -> Settled {
        if let Settled::Judged(packet) = &result {
            let Some(bytes) = self
                .report_bytes
                .checked_add(packet.bytes)
                .filter(|bytes| *bytes <= crate::frame::emit::JOB_REPORT_LIMIT)
            else {
                return Settled::Unjudged(fault(
                    "the selected jobs exceeded the combined report memory limit",
                ));
            };
            self.report_bytes = bytes;
            if let Some(steps) = packet.worker.document["steps"].as_array() {
                self.steps.extend(steps.iter().cloned());
            }
        }
        result
    }

    fn take(&mut self, id: &JobId) -> Result<Option<Settled>, Failure> {
        if let Some(result) = self.results.remove(id) {
            return Ok(Some(result));
        }
        match self.graph.state(id) {
            None => Ok(None),
            Some(State::Blocked(need)) => Ok(Some(Settled::Blocked(need.clone()))),
            Some(State::NotRun(_)) => Ok(Some(Settled::NotRun(
                "the graph stopped before submission".into(),
            ))),
            Some(_) => Err(fault(format!("there is no receipt for {id:?}"))),
        }
    }

    fn next_poll(&self) -> Duration {
        self.waiting
            .values()
            .map(|pending| pending.check_at.saturating_duration_since(Instant::now()))
            .min()
            .unwrap_or(Duration::from_millis(150))
            .min(Duration::from_millis(150))
    }
}

impl Leaf {
    fn settled(self) -> Result<Settled, Failure> {
        let receipt = self.retired.finished();
        let result = match &receipt.ended {
            Ended::Exited(status) if receipt.left == 0 => {
                let exit = status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .ok_or_else(|| fault("unreadable worker exit"));
                let packet = exit.and_then(|exit| {
                    let packet = reports::Packet::read(
                        self.report,
                        &self.run,
                        &self.target,
                        exit,
                        self.warnings,
                        receipt.temp.clone(),
                    )?;
                    let rows = packet.worker.document["targets"][0]["parts"].as_array();
                    let expected = match &self.part {
                        Some(name) => {
                            rows.is_some_and(|rows| rows.len() == 1 && rows[0]["name"] == *name)
                        }
                        None => rows.is_none_or(Vec::is_empty),
                    };
                    if !packet.has_target() {
                        return Ok(packet);
                    }
                    let evidence = packet.worker.evidence.as_ref().filter(|evidence| {
                        exit != 0 || (!evidence.filter_missed && evidence.reason.is_none())
                    });
                    if !expected || evidence.is_none() {
                        return Err(fault("the worker did not report its exact leaf"));
                    }
                    Ok(packet)
                });
                let measured = fast_gate_queue::history::MeasuredRun::exited(receipt);
                let job = self.retired.finish(reports::verdict(&packet))?;
                let packet = packet?;
                super::record_verified(self.history, measured, &job, &packet);
                return Ok(Settled::Judged(Box::new(packet)));
            }
            Ended::Cancelled(None) => Settled::NotRun("cancelled before payload exec".into()),
            Ended::Cancelled(Some(_)) => Settled::Stopped("cancelled after payload exec".into()),
            Ended::NotRun(reason) => Settled::without_exec(reason.clone()),
            Ended::Retired(reason) => {
                let mut fault = Diagnostic::error(&code::COMMAND_NOT_RUN, reason);
                if let Some(usage) = &receipt.temp {
                    fault.notes.push(usage.summary());
                }
                Settled::Unjudged(fault.into())
            }
            _ => Settled::Unjudged(fault("the job has no verified worker report")),
        };
        self.retired
            .finish(Verdict::Unjudged("no judged worker report".into()))?;
        Ok(result)
    }
}
