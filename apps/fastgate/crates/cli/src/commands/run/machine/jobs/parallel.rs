//! Drive the selected graph's exact ready tickets through verified retirement.

mod gate_budget;
mod ordinary;
mod report;

use super::{
    Delivery, Draft, Driver, Launching, Leaf, Preparation, Prepared, Selection, fault, leaf_width,
    output_fault, rebuild, reports, staging,
};
use crate::frame::{LogDirectory, TargetJob};
use fastgate_config::JobId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::jobs::{
    invocation::Close,
    lifecycle::{AdmittedJob, Verdict},
};
use fastgate_queue::model::{LockMode, Registration};
use fastgate_queue::schedule::{Reason, Verdict as AdmissionVerdict};
use fastgate_queue::{Ended, JobAdmission, QueuedJob, Request, RunId};
use fastgate_run::folder::Folder;
use fastgate_run::session::{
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
    wait: Option<Reason>,
}

enum Attempt {
    Settled(Settled),
    Rebuild(Registration, Box<rebuild::Retry>),
}

enum Settled {
    Prepared(Box<staging::Published>),
    StageComplete,
    MountChanged(std::path::PathBuf),
    Judged(Box<reports::Packet>),
    NotRun(String),
    Expired(String),
    Blocked(JobId),
    Stopped(String),
    Unjudged(Failure),
}

impl Settled {
    fn without_exec(reason: String) -> Self {
        if reason.ends_with("the admission deadline expired")
            || reason.starts_with("the start deadline expired")
        {
            Self::Expired(reason)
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
            Self::NotRun(_) | Self::Expired(_) | Self::Blocked(_) => Completion::NotRun,
            Self::Stopped(_) => Completion::Stopped,
        }
    }
}

struct Batch {
    graph: Graph<Registration>,
    gate_threads: Option<gate_budget::Threads>,
    frozen: BTreeMap<JobId, (Request, Prepared)>,
    stages: BTreeMap<JobId, staging::Group>,
    steps: Vec<Value>,
    registrations: BTreeMap<JobId, Registration>,
    waiting: BTreeMap<JobId, Pending>,
    results: BTreeMap<JobId, Settled>,
    rebuild_causes: BTreeMap<JobId, String>,
    cache: BTreeMap<JobId, super::cache::Pending>,
    report_bytes: usize,
    timing_bytes: usize,
    publication: Publication,
    /// When each job was granted and when it settled, for a split target's own wall time.
    spans: BTreeMap<JobId, (Instant, Option<Instant>)>,
}

enum Publication {
    Complete,
    Incomplete {
        id: JobId,
        expired: bool,
        failure: Failure,
    },
}

impl Driver<'_, '_, '_> {
    pub(super) fn audit_prepare(
        &self,
        selection: Selection<'_>,
        warnings: Vec<Diagnostic>,
    ) -> Result<super::Outcome, Failure> {
        let Selection { prepare, .. } = selection;
        let Some(target) = prepare.first().and_then(|chosen| match chosen {
            Preparation::Audit(candidate, _) => Some(candidate.target),
            _ => None,
        }) else {
            return Err(fault("the selection has no shared preparation"));
        };
        let dir = self.report_directory()?;
        let multiple = prepare.len() > 1;
        let mut steps = Vec::new();
        for (index, chosen) in prepare.into_iter().enumerate() {
            let Preparation::Audit(candidate, proof) = chosen else {
                return Err(fault("the selection has no prepare audit"));
            };
            let id = JobId::Prepare(index);
            if multiple {
                // Close and retire each recording job before the next can ask for room.
                let checkout = super::super::project::checkout_root(self.work.loaded)?;
                let invocation = self
                    .ledger
                    .register_invocation(RunId::generate(), &checkout)?;
                let _signal_fence = self
                    .interrupt
                    .close_invocation_on_signal(self.ledger.clone(), invocation.clone())
                    .map_err(output_fault)?;
                let driver = Driver {
                    invocation: &invocation,
                    ..*self
                };
                let result = driver.audit_group(id, candidate, LogDirectory::Private);
                if result.is_err() {
                    driver.close("the prepare audit could not finish");
                }
                steps.extend(result?);
            } else {
                steps.extend(self.audit_group(
                    id,
                    candidate,
                    LogDirectory::Invocation(dir.identity()),
                )?);
            }
            proof.save()?;
        }
        Ok(super::Outcome::new()
            .text(format!(
                "fastgate audit {target} verified the prepare mount boundary\nlog: {}\n",
                dir.path().display()
            ))
            .field("target", target)
            .field("log", dir.path())
            .field("run_id", self.work.run_id)
            .field("steps", steps)
            .diagnostics(warnings))
    }

    fn audit_group(
        &self,
        id: JobId,
        candidate: staging::Candidate<'_>,
        logs: LogDirectory,
    ) -> Result<Vec<Value>, Failure> {
        let ids = std::iter::once(&id)
            .chain(&candidate.plan.readers)
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let stage = staging::Group::new(
            self.invocation,
            id.clone(),
            candidate,
            PrepareMode::Audit,
            &ids,
        );
        let drafts = self.draft_graph(&ids, std::iter::once(&stage))?;
        let manifest = match stage.funding(self, &drafts)? {
            staging::Funding::Shared(manifest) => manifest,
            staging::Funding::PerPart(diagnostic) => return Err(fault(diagnostic.cause)),
        };
        let mut jobs = self.freeze(drafts, logs, false)?;
        stage.declare(self, manifest)?;
        let (request, prepared) = jobs
            .remove(&id)
            .ok_or_else(|| fault("the prepare audit has no frozen producer"))?;
        let result = self.record_prepare(&stage, request, prepared);
        self.ledger.close_invocation(
            self.invocation,
            Close::Stop("the prepare audit runs only the producer".into()),
        )?;
        let retired = stage.retire(self, jobs.into_values().map(|(_, job)| job.run));
        match (result, retired) {
            (Ok(steps), Ok(())) => Ok(steps),
            (Err(mut proof), Err(retirement)) => {
                proof.0.extend(retirement.0);
                Err(proof)
            }
            (Err(fault), _) | (_, Err(fault)) => Err(fault),
        }
    }

    fn record_prepare(
        &self,
        stage: &staging::Group,
        request: Request,
        mut prepared: Prepared,
    ) -> Result<Vec<Value>, Failure> {
        let ready = self.ledger.ready_job(&prepared.run, self.invocation)?;
        let queue = self.admission_queue(&request, &mut prepared)?;
        let mut waiting = queue.submit_job_with_outputs(request, &ready, stage.uses(&stage.id))?;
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
                JobAdmission::NotRun(job) => {
                    let why = match job.result() {
                        Some(Verdict::NotRun(why)) => why.as_str(),
                        _ => "the prepare audit did not start",
                    };
                    return Err(fault(why));
                }
                JobAdmission::Granted(job) if job.grant().registration == registration => {
                    break job;
                }
                JobAdmission::Granted(_) => {
                    return Err(fault("the queue granted a different prepare audit"));
                }
            }
        };
        let writer = stage
            .writer(&stage.id)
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
        mut warnings: Vec<Diagnostic>,
    ) -> Result<Delivery, Failure> {
        let Selection { mut graph, prepare } = selection;
        let prepare = prepare
            .into_iter()
            .enumerate()
            .map(|(index, chosen)| match chosen {
                Preparation::Shared(candidate, proof) => {
                    Ok((JobId::Prepare(index), candidate, proof))
                }
                Preparation::Audit(_, _) => Err(fault("an audit cannot dispatch shared readers")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !prepare.is_empty() {
            let groups = prepare
                .iter()
                .map(|(id, candidate, _)| (id.clone(), candidate.plan.readers.clone()))
                .collect();
            graph
                .group_prepares(&groups)
                .map_err(|_| fault("the graph could not group its prepare jobs"))?;
        }
        let ids = graph
            .nodes()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let (stages, _proofs): (BTreeMap<_, _>, Vec<_>) = prepare
            .into_iter()
            .map(|(id, candidate, proof)| {
                let stage = staging::Group::new(
                    self.invocation,
                    id.clone(),
                    candidate,
                    PrepareMode::Run,
                    &ids,
                );
                ((id, stage), proof)
            })
            .unzip();
        let mut drafts = self.draft_graph(&ids, stages.values())?;
        let mut manifests = BTreeMap::new();
        for (id, stage) in &stages {
            match stage.funding(self, &drafts)? {
                staging::Funding::Shared(manifest) => {
                    manifests.insert(id.clone(), manifest);
                }
                staging::Funding::PerPart(warning) => {
                    warnings.push(warning);
                    if stages.len() == 1 {
                        return Ok(Delivery::PerPart(warnings));
                    }
                    return self.retry_unstarted(warnings);
                }
            }
        }
        if let Some(lock) = conflicting_reader_lock(manifests.values()) {
            warnings.push(prepare_warning(format!(
                "prepare generations need conflicting access to lock `{lock}`, so the parts will prepare separately"
            )));
            return self.retry_unstarted(warnings);
        }
        let dir = self.report_directory()?;
        let logs = LogDirectory::Invocation(dir.identity());
        let cached = ordinary::plan(self, &mut graph, &mut drafts, logs)?;
        let gate_threads = gate_budget::fund(self, &mut drafts)?;
        let frozen = self.freeze(drafts, logs, stages.len() > 1)?;
        for (id, manifest) in manifests {
            stages[&id].declare(self, manifest)?;
        }
        let mut batch = Batch {
            graph,
            gate_threads,
            frozen,
            stages,
            steps: Vec::new(),
            registrations: BTreeMap::new(),
            waiting: BTreeMap::new(),
            results: BTreeMap::new(),
            rebuild_causes: BTreeMap::new(),
            cache: cached.pending,
            report_bytes: 0,
            timing_bytes: 0,
            publication: Publication::Complete,
            spans: BTreeMap::new(),
        };
        batch.retain_hits(cached.hits)?;
        let retry = self.drive(&mut batch)?;
        let mut warnings = warnings;
        if let Some(retry) = retry {
            drop(std::mem::take(&mut batch.waiting));
            for stage in batch.stages.into_values() {
                stage.retire(
                    self,
                    batch.frozen.values().map(|(_, plan)| plan.run.clone()),
                )?;
            }
            self.ledger.drain_invocation(self.invocation)?;
            warnings.push(retry);
            return Ok(Delivery::RetryPrepare(warnings));
        }
        let mut producers = BTreeMap::new();
        for (id, stage) in std::mem::take(&mut batch.stages) {
            producers.insert(id, stage.target.clone());
            if let Err(failure) = stage.retire(
                self,
                batch.frozen.values().map(|(_, plan)| plan.run.clone()),
            ) {
                warnings.extend(failure.0);
            }
        }
        self.reconcile_publication(&mut batch)?;
        batch.retain_abandoned_rebuilds();
        report::render_selection(self, &dir, batch, warnings, &producers)
    }

    fn retry_unstarted(&self, warnings: Vec<Diagnostic>) -> Result<Delivery, Failure> {
        self.ledger.close_invocation(
            self.invocation,
            Close::Stop("the prepare generations could not reserve their shared room".into()),
        )?;
        self.ledger.drain_invocation(self.invocation)?;
        Ok(Delivery::RetryPrepare(warnings))
    }

    fn report_directory(&self) -> Result<Folder, Failure> {
        super::super::super::run_dir(self.home, self.work.project, self.work.run_id)
    }

    fn freeze(
        &self,
        drafts: BTreeMap<JobId, (Request, Draft)>,
        logs: LogDirectory,
        multiple: bool,
    ) -> Result<BTreeMap<JobId, (Request, Prepared)>, Failure> {
        drafts
            .into_iter()
            .map(|(id, (request, mut draft))| {
                draft.plan.logs = match (&id, logs) {
                    (JobId::Prepare(_), LogDirectory::Invocation(identity)) if multiple => {
                        LogDirectory::GraphJob(identity)
                    }
                    (JobId::Target(name), LogDirectory::Invocation(identity))
                        if draft.plan.staging.is_some()
                            || !self.work.loaded.config.runs[name].needs.is_empty() =>
                    {
                        LogDirectory::GraphJob(identity)
                    }
                    _ => logs,
                };
                Ok((id, (request, self.register(draft)?)))
            })
            .collect()
    }

    fn draft_graph<'a>(
        &self,
        ids: &BTreeMap<JobId, RunId>,
        stages: impl IntoIterator<Item = &'a staging::Group>,
    ) -> Result<BTreeMap<JobId, (Request, Draft)>, Failure> {
        let stages: Vec<_> = stages.into_iter().collect();
        let mut plans = BTreeMap::new();
        for (id, run) in ids {
            let stage = stages.iter().copied().find(|stage| stage.owns(id));
            let (target, part) = match id {
                JobId::Prepare(_) => {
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
                logs: LogDirectory::Private,
                record_result: false,
                record_tree: false,
                record_rust_cases: false,
                subset: None,
                tree_sample: None,
                files: None,
                cache_artifacts: false,
            };
            let width = match id {
                JobId::Prepare(_) => 1,
                _ => {
                    leaf_width(&self.work.loaded.config.runs[plan.part.as_ref().unwrap_or(target)])
                }
            };
            let job = self.draft(plan, run.clone(), width, Vec::new())?;
            plans.insert(id.clone(), job);
        }
        Ok(plans)
    }

    fn publish(&self, batch: &mut Batch) -> Result<(), Failure> {
        let stage_pending = batch
            .stages
            .values()
            .any(staging::Group::awaits_publication);
        let mut spare_threads = gate_budget::spare_threads(batch);
        let result = batch.graph.submit_ready_where(
            |id| !stage_pending || matches!(id, JobId::Prepare(_)),
            |id| {
                let (request, plan) = batch
                    .frozen
                    .get_mut(id)
                    .ok_or_else(|| fault("the ready node has no frozen job"))?;
                if let Some(spare) = &mut spare_threads {
                    gate_budget::reserve_siblings(&mut request.ask, spare);
                }
                self.size_rebuild(request, plan)?;
                let ready = self.ledger.ready_job(&plan.run, self.invocation)?;
                let uses = batch
                    .stages
                    .values()
                    .find(|stage| stage.owns(id))
                    .map(|stage| stage.uses(id))
                    .unwrap_or_default();
                let queue = self.admission_queue(request, plan)?;
                let ticket = queue.submit_job_with_outputs(request.clone(), &ready, uses)?;
                let registration = ticket.registration().clone();
                if let Some(threads) = &mut batch.gate_threads {
                    threads.claims.insert(id.clone(), ticket.threads_max());
                }
                let (_, plan) = batch.frozen.remove(id).expect("a frozen job");
                batch.registrations.insert(id.clone(), registration.clone());
                batch.waiting.insert(
                    id.clone(),
                    Pending {
                        ticket,
                        plan,
                        check_at: Instant::now(),
                        wait: None,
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
            Some(Verdict::NotRun(why)) if *expired => Settled::Expired(why.clone()),
            Some(Verdict::NotRun(why)) => Settled::NotRun(why.clone()),
            _ => Settled::Unjudged(Failure(std::mem::take(&mut failure.0))),
        };
        let id = id.clone();
        let result = batch.keep_first_cap(&id, result);
        batch.results.insert(id, result);
        Ok(())
    }

    fn drive(&self, batch: &mut Batch) -> Result<Option<Diagnostic>, Failure> {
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
        receive: &mpsc::Receiver<(JobId, Result<Attempt, Failure>)>,
        mut launch: impl FnMut(
            JobId,
            Prepared,
            AdmittedJob,
            Option<staging::WriterPlan>,
        ) -> Result<(), Failure>,
    ) -> Result<Option<Diagnostic>, Failure> {
        loop {
            self.observe_trigger(batch)?;
            for (id, result) in receive.try_iter() {
                self.settle_attempt(batch, id, result)?;
            }
            if let Some(retry) = batch.mount_retry() {
                self.ledger
                    .close_invocation(self.invocation, Close::Stop(retry.cause.clone()))?;
                return Ok(Some(retry));
            }
            self.publish(batch)?;
            self.poll_tickets(batch, &mut launch)?;
            if let Some(retry) = batch.room_retry() {
                self.ledger
                    .close_invocation(self.invocation, Close::Stop(retry.cause.clone()))?;
                return Ok(Some(retry));
            }
            if batch.active_jobs() == 0 {
                return Ok(None);
            }
            if let Ok((id, result)) = receive.recv_timeout(batch.next_poll()) {
                self.settle_attempt(batch, id, result)?;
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
                    pending.wait = match reason {
                        AdmissionVerdict::Waits { reason, .. } => Some(reason),
                        _ => None,
                    };
                    pending.check_at = Instant::now() + retry_after;
                    batch.waiting.insert(id, pending);
                }
                JobAdmission::Granted(job) => {
                    let grant = job.grant();
                    if grant.registration != batch.registrations[&id] {
                        return Err(fault("the queue granted a different job registration"));
                    }
                    if let Some(threads) = &mut batch.gate_threads {
                        threads.claims.insert(id.clone(), grant.grant.threads);
                    }
                    if let JobId::Target(target) = &id
                        && let Some(cache) = batch.cache.get_mut(&id)
                        && let Some(hit) = cache.reuse_granted(self, target, &job)
                    {
                        batch.cache.remove(&id);
                        let result = self.reuse_granted(pending.plan, job, hit)?;
                        let super::LeafOutcome::Report(packet) = result else {
                            return Err(fault("the cached pass has no verified report"));
                        };
                        self.settle(batch, id, Settled::Judged(Box::new(packet)))?;
                        continue;
                    }
                    let writer = if let Some(stage) =
                        batch.stages.values_mut().find(|stage| stage.owns(&id))
                    {
                        stage.reader_granted(&batch.registrations[&id])?;
                        stage.writer(&id)
                    } else {
                        None
                    };
                    batch
                        .spans
                        .entry(id.clone())
                        .or_insert((Instant::now(), None));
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
                    if let Some(stage) = batch.stages.values_mut().find(|stage| stage.owns(&id)) {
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
    ) -> Result<Attempt, Failure> {
        let registration = job.grant().registration;
        let output = writer
            .map(|writer| {
                let output = job.fund_output(&writer.generation)?;
                Ok::<_, Failure>((writer, output))
            })
            .transpose()?;
        let Launching::Started(active) = self.start(prepared, job)? else {
            return Ok(Attempt::Settled(Settled::NotRun(
                "cancelled before launch".into(),
            )));
        };
        let mut leaf = self.retire(active)?;
        if let Some((writer, output)) = output
            && !matches!(leaf.retired.finished().ended, Ended::Cancelled(_))
        {
            return writer
                .publish(leaf, output, &registration, self)
                .map(|publication| match publication {
                    staging::Publication::Verified(stage) => Settled::Prepared(stage),
                    staging::Publication::MountChanged(log) => Settled::MountChanged(log),
                })
                .map(Attempt::Settled);
        }
        if let Some(retry) = leaf.retry.take() {
            leaf.finish_rebuild_attempt(self, &retry.reason)?;
            return Ok(Attempt::Rebuild(registration, Box::new(retry)));
        }
        self.cancel_tree_if_proved(&leaf);
        leaf.settled(self).map(Attempt::Settled)
    }

    fn settle_attempt(
        &self,
        batch: &mut Batch,
        id: JobId,
        result: Result<Attempt, Failure>,
    ) -> Result<(), Failure> {
        let (registration, retry) = match result {
            Ok(Attempt::Settled(result)) => return self.settle_grant(batch, id, result),
            Err(error) => return self.settle_grant(batch, id, Settled::Unjudged(error)),
            Ok(Attempt::Rebuild(registration, retry)) => (registration, *retry),
        };
        if batch.registrations.get(&id) != Some(&registration) {
            return Err(fault("the memory retry names a different job registration"));
        }
        self.observe_trigger(batch)?;
        if batch.graph.stopped().is_some()
            || self.interrupt.requested()
            || Instant::now() >= retry.draft.deadline
        {
            return self.settle_grant(batch, id, Settled::Unjudged(fault(retry.reason)));
        }
        let prepared = match self.register(retry.draft) {
            Ok(prepared) => prepared,
            Err(mut error) => {
                error
                    .0
                    .push(Diagnostic::warning(&code::NOT_MEASURED, retry.reason));
                return self.settle_grant(batch, id, Settled::Unjudged(error));
            }
        };
        batch
            .graph
            .retry_retired(&id, registration)
            .map_err(|_| fault("the retiring memory attempt was not eligible for retry"))?;
        batch.registrations.remove(&id);
        if let Some(threads) = &mut batch.gate_threads {
            threads.claims.remove(&id);
        }
        batch.rebuild_causes.insert(id.clone(), retry.reason);
        batch.frozen.insert(id, (retry.request, prepared));
        Ok(())
    }

    fn settle_grant(&self, batch: &mut Batch, id: JobId, result: Settled) -> Result<(), Failure> {
        let result = if let Some(stage) = batch.stages.values_mut().find(|stage| stage.owns(&id)) {
            match result {
                Settled::Prepared(published) => {
                    batch.steps.extend(stage.published(*published)?);
                    for pending in batch.waiting.values_mut() {
                        pending.check_at = Instant::now();
                        pending.wait = None;
                    }
                    Settled::StageComplete
                }
                Settled::Judged(_)
                | Settled::NotRun(_)
                | Settled::Expired(_)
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

    fn settle(&self, batch: &mut Batch, id: JobId, mut result: Settled) -> Result<(), Failure> {
        self.observe_trigger(batch)?;
        result = batch.keep_first_cap(&id, result);
        if let Some(pending) = batch.cache.remove(&id)
            && let Settled::Judged(packet) = &mut result
        {
            match &id {
                JobId::Target(name) | JobId::Part { parent: name, .. } => {
                    pending.settle(self, name, packet)?;
                }
                _ => return Err(fault("a prepare job had a target cache record")),
            }
        }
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
        if let Some((_, end)) = batch.spans.get_mut(&id) {
            *end = Some(Instant::now());
        }
        if let Some(threads) = &mut batch.gate_threads {
            threads.claims.remove(&id);
        }
        batch.results.insert(id, result);
        Ok(())
    }
}

fn conflicting_reader_lock<'a>(
    manifests: impl Iterator<Item = &'a fastgate_queue::jobs::output::OutputManifest>,
) -> Option<&'a str> {
    let mut held = BTreeMap::new();
    for manifest in manifests {
        for (name, &mode) in &manifest.reader.locks {
            if held.insert(name, mode).is_some_and(|previous| {
                previous == LockMode::Exclusive || mode == LockMode::Exclusive
            }) {
                return Some(name);
            }
        }
    }
    None
}

fn prepare_warning(cause: impl Into<String>) -> Diagnostic {
    Diagnostic::warning(&fastgate_diag::codes::run::SERIAL_PARTS, cause)
}

impl Batch {
    fn keep_first_cap(&mut self, id: &JobId, result: Settled) -> Settled {
        let Some(cause) = self.rebuild_causes.remove(id) else {
            return result;
        };
        match result {
            Settled::Unjudged(mut error) => {
                error
                    .0
                    .push(Diagnostic::warning(&code::NOT_MEASURED, cause));
                Settled::Unjudged(error)
            }
            Settled::NotRun(why) | Settled::Expired(why) | Settled::Stopped(why) => {
                Settled::Unjudged(fault(format!(
                    "{cause}. The replacement could not finish: {why}"
                )))
            }
            _ => result,
        }
    }

    fn retain_abandoned_rebuilds(&mut self) {
        for (id, cause) in std::mem::take(&mut self.rebuild_causes) {
            let fault = fault(format!("{cause}. The replacement was not admitted"));
            self.results.insert(id, Settled::Unjudged(fault));
        }
    }

    fn mount_retry(&self) -> Option<Diagnostic> {
        if let Some(log) = self.results.values().find_map(|result| match result {
            Settled::MountChanged(log) => Some(log),
            _ => None,
        }) {
            return Some(
                prepare_warning(
                    "the shared prepare mount tree changed, so the parts will prepare separately",
                )
                .note(format!("See the step log at {}", log.display())),
            );
        }
        None
    }

    fn room_retry(&self) -> Option<Diagnostic> {
        if self.graph.stopped().is_some()
            || self.stages.len() < 2
            || self.waiting.len() != self.active_jobs()
            || !self
                .results
                .values()
                .any(|result| matches!(result, Settled::StageComplete))
            || self
                .waiting
                .keys()
                .any(|id| !matches!(id, JobId::Prepare(_)))
        {
            return None;
        }
        // The barrier is still closed. A retained generation can consume the room another
        // producer needs, so do not hold the readers behind a waiter that may need them to drain.
        self.waiting.values().filter_map(|pending| pending.wait.as_ref()).find(|wait| matches!(wait,
            Reason::Threads { .. } | Reason::Memory { .. } | Reason::Floor { .. }
            | Reason::Cgroup { .. } | Reason::ShareThreads { .. } | Reason::ShareMemory { .. }
            | Reason::DiskFloor { .. } | Reason::DiskPaths { .. } | Reason::Lock { .. }
        )).map(|wait| prepare_warning(format!(
            "the next prepare generation could not reserve room before the publication barrier ({}), so the parts will prepare separately",
            fastgate_queue::view::reason_text(wait)
        )))
    }

    fn retain_report(&mut self, mut result: Settled) -> Settled {
        if let Settled::Judged(packet) = &mut result {
            self.make_report_room(packet);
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
            if let Some((_, bytes)) = &packet.timing {
                let total = self.timing_bytes.saturating_add(*bytes);
                if total <= crate::frame::emit::JOB_REPORT_LIMIT {
                    self.timing_bytes = total;
                } else if let Err(failure) = packet.omit_timings("combined timing limit") {
                    return Settled::Unjudged(failure);
                }
            }
            if let Some(steps) = packet.worker.document["steps"].as_array() {
                self.steps.extend(steps.iter().cloned());
            }
        }
        result
    }

    fn make_report_room(&mut self, packet: &mut reports::Packet) {
        let limit = crate::frame::emit::JOB_REPORT_LIMIT;
        if self.report_bytes.saturating_add(packet.bytes) <= limit {
            return;
        }
        packet.omit_failure_output();
        for prior in self.results.values_mut() {
            if self.report_bytes.saturating_add(packet.bytes) <= limit {
                break;
            }
            if let Settled::Judged(prior) = prior {
                self.report_bytes -= prior.omit_failure_output();
            }
        }
    }

    fn retain_hits(&mut self, hits: BTreeMap<JobId, reports::Packet>) -> Result<(), Failure> {
        for (id, packet) in hits {
            let result = self.retain_report(Settled::Judged(Box::new(packet)));
            if let Settled::Unjudged(failure) = result {
                return Err(failure);
            }
            self.results.insert(id, result);
        }
        Ok(())
    }

    fn active_jobs(&self) -> usize {
        self.registrations
            .keys()
            .filter(|id| !self.results.contains_key(*id))
            .count()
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
    fn settled(self, driver: &Driver<'_, '_, '_>) -> Result<Settled, Failure> {
        let receipt = self.retired.finished();
        let result = match &receipt.ended {
            Ended::Exited(status) if receipt.left == 0 => {
                let measured = self.measure();
                let exit = status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .ok_or_else(|| fault("unreadable worker exit"));
                let mut retry = None;
                let packet = exit.and_then(|exit| {
                    let mut packet = reports::Packet::read(
                        self.report,
                        (&self.run, &self.target),
                        exit,
                        self.warnings,
                        receipt.temp.clone(),
                        receipt.cap_at_peak,
                        Some(&driver.work.loaded.root),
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
                    retry = super::cut::reconcile(
                        driver,
                        &self.run,
                        self.rust_cut.as_ref(),
                        &mut packet,
                    )?;
                    Ok(packet)
                });
                if let Some(why) = retry {
                    return match driver.retry_rust_full(
                        &self.run,
                        self.retired,
                        &self.target,
                        self.logs,
                        why,
                    )? {
                        super::LeafOutcome::Report(packet) => Ok(Settled::Judged(Box::new(packet))),
                        super::LeafOutcome::Abort(_) => {
                            Err(fault("the whole Rust retry had no judged target"))
                        }
                    };
                }
                let sample = fastgate_status::insights::MemorySample::from_finished(
                    self.part.as_deref().unwrap_or(&self.target),
                    fastgate_status::insights::UnitKind::Test,
                    self.grant_memory,
                    receipt,
                );
                let job = self.retired.finish(reports::verdict(&packet))?;
                let mut packet = packet?;
                if let Some((timing, _)) = &mut packet.timing {
                    timing.memory = sample;
                }
                packet.observe(driver.ctx);
                super::record_verified(
                    self.history,
                    self.rebuild,
                    (self.grant_threads, self.grant_memory),
                    self.whole_command,
                    measured,
                    &job,
                    &packet,
                );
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
