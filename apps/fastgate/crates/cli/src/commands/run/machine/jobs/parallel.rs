//! Drive the selected graph's exact ready tickets through verified retirement.

mod gate_budget;
mod report;

use super::{
    Delivery, Draft, Driver, Launching, Leaf, Prepared, fault, leaf_width, output_fault, rebuild,
    reports,
};
use crate::frame::{LogDirectory, TargetJob};
use fastgate_config::JobId;
use fastgate_diag::{Diagnostic, codes::queue as code};
use fastgate_queue::jobs::{
    invocation::Close,
    lifecycle::{AdmittedJob, Verdict},
};
use fastgate_queue::model::Registration;
use fastgate_queue::{Ended, JobAdmission, QueuedJob, Request, RunId};
use fastgate_run::folder::Folder;
use fastgate_run::session::{
    StopReason,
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

enum Attempt {
    Settled(Settled),
    Rebuild(Registration, Box<rebuild::Retry>),
}

enum Settled {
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
            Self::Unjudged(_) => Completion::Unjudged,
            Self::NotRun(_) | Self::Expired(_) | Self::Blocked(_) => Completion::NotRun,
            Self::Stopped(_) => Completion::Stopped,
        }
    }
}

struct Batch {
    graph: Graph<Registration>,
    gate_threads: Option<gate_budget::Threads>,
    frozen: BTreeMap<JobId, (Request, Prepared)>,
    steps: Vec<Value>,
    registrations: BTreeMap<JobId, Registration>,
    waiting: BTreeMap<JobId, Pending>,
    results: BTreeMap<JobId, Settled>,
    rebuild_causes: BTreeMap<JobId, String>,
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

impl Driver<'_, '_> {
    pub(super) fn parallel(
        &self,
        graph: Graph<Registration>,
        warnings: Vec<Diagnostic>,
    ) -> Result<Delivery, Failure> {
        let ids = graph
            .nodes()
            .map(|id| (id.clone(), RunId::generate()))
            .collect();
        let dir = self.report_directory()?;
        let logs = LogDirectory::Invocation(dir.identity());
        let mut drafts = self.draft_graph(&ids)?;
        let gate_threads = gate_budget::fund(self, &mut drafts)?;
        let frozen = self.freeze(drafts, logs)?;
        let mut batch = Batch {
            graph,
            gate_threads,
            frozen,
            steps: Vec::new(),
            registrations: BTreeMap::new(),
            waiting: BTreeMap::new(),
            results: BTreeMap::new(),
            rebuild_causes: BTreeMap::new(),
            report_bytes: 0,
            timing_bytes: 0,
            publication: Publication::Complete,
            spans: BTreeMap::new(),
        };
        self.drive(&mut batch)?;
        self.reconcile_publication(&mut batch)?;
        batch.retain_abandoned_rebuilds();
        report::render_selection(self, &dir, batch, warnings)
    }

    fn report_directory(&self) -> Result<Folder, Failure> {
        super::super::super::run_dir(self.home, self.work.project, self.work.run_id)
    }

    fn freeze(
        &self,
        drafts: BTreeMap<JobId, (Request, Draft)>,
        logs: LogDirectory,
    ) -> Result<BTreeMap<JobId, (Request, Prepared)>, Failure> {
        drafts
            .into_iter()
            .map(|(id, (request, mut draft))| {
                draft.plan.logs = match (&id, logs) {
                    (JobId::Target(name), LogDirectory::Invocation(identity))
                        if !self.work.loaded.config.runs[name].needs.is_empty() =>
                    {
                        LogDirectory::GraphJob(identity)
                    }
                    _ => logs,
                };
                Ok((id, (request, self.register(draft)?)))
            })
            .collect()
    }

    fn draft_graph(
        &self,
        ids: &BTreeMap<JobId, RunId>,
    ) -> Result<BTreeMap<JobId, (Request, Draft)>, Failure> {
        let mut plans = BTreeMap::new();
        for (id, run) in ids {
            let (target, part) = match id {
                JobId::Target(name) => (name, None),
                JobId::Part { parent, name } => (parent, Some(name.clone())),
                JobId::Prepare(_) | JobId::Step(_) => {
                    return Err(fault("the graph selected a grouped prepare step"));
                }
            };
            let width = leaf_width(&self.work.loaded.config.runs[part.as_ref().unwrap_or(target)]);
            let plan = TargetJob {
                selection: self.work.picked.targets.clone(),
                target: target.clone(),
                part,
                registration: self.invocation.clone(),
                invocation: self.invocation.clone(),
                logs: LogDirectory::Private,
            };
            let job = self.draft(plan, run.clone(), width, Vec::new())?;
            plans.insert(id.clone(), job);
        }
        Ok(plans)
    }

    fn publish(&self, batch: &mut Batch) -> Result<(), Failure> {
        let mut spare_threads = gate_budget::spare_threads(batch);
        let result = batch.graph.submit_ready(|id| {
            let (request, plan) = batch
                .frozen
                .get_mut(id)
                .ok_or_else(|| fault("the ready node has no frozen job"))?;
            if let Some(spare) = &mut spare_threads {
                gate_budget::reserve_siblings(&mut request.ask, spare);
            }
            self.size_rebuild(request, plan)?;
            let ready = self.ledger.ready_job(&plan.run, self.invocation)?;
            let queue = self.admission_queue(request, plan)?;
            let ticket = queue.submit_job(request.clone(), &ready)?;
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
                },
            );
            Ok(registration)
        });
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

    fn drive(&self, batch: &mut Batch) -> Result<(), Failure> {
        thread::scope(|scope| {
            let (send, receive) = mpsc::channel();
            self.drive_until_settled(batch, &receive, |id, prepared, job| {
                let send = send.clone();
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.run_leaf(prepared, job)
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
        mut launch: impl FnMut(JobId, Prepared, AdmittedJob) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        loop {
            self.observe_trigger(batch)?;
            for (id, result) in receive.try_iter() {
                self.settle_attempt(batch, id, result)?;
            }
            self.publish(batch)?;
            self.poll_tickets(batch, &mut launch)?;
            if batch.active_jobs() == 0 {
                return Ok(());
            }
            if let Ok((id, result)) = receive.recv_timeout(batch.next_poll()) {
                self.settle_attempt(batch, id, result)?;
            }
        }
    }

    fn poll_tickets(
        &self,
        batch: &mut Batch,
        launch: &mut impl FnMut(JobId, Prepared, AdmittedJob) -> Result<(), Failure>,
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
                    let grant = job.grant();
                    if grant.registration != batch.registrations[&id] {
                        return Err(fault("the queue granted a different job registration"));
                    }
                    if let Some(threads) = &mut batch.gate_threads {
                        threads.claims.insert(id.clone(), grant.grant.threads);
                    }
                    batch
                        .spans
                        .entry(id.clone())
                        .or_insert((Instant::now(), None));
                    launch(id, pending.plan, job)?;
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
                    self.settle(batch, id, Settled::without_exec(reason.clone()))?;
                }
            }
        }
        Ok(())
    }

    fn run_leaf(&self, prepared: Prepared, job: AdmittedJob) -> Result<Attempt, Failure> {
        let registration = job.grant().registration;
        let Launching::Started(active) = self.start(prepared, job)? else {
            return Ok(Attempt::Settled(Settled::NotRun(
                "cancelled before launch".into(),
            )));
        };
        let mut leaf = self.retire(active)?;
        if let Some(retry) = leaf.retry.take() {
            leaf.finish_rebuild_attempt(&retry.reason)?;
            return Ok(Attempt::Rebuild(registration, Box::new(retry)));
        }
        leaf.settled(self).map(Attempt::Settled)
    }

    fn settle_attempt(
        &self,
        batch: &mut Batch,
        id: JobId,
        result: Result<Attempt, Failure>,
    ) -> Result<(), Failure> {
        let (registration, retry) = match result {
            Ok(Attempt::Settled(result)) => return self.settle(batch, id, result),
            Err(error) => return self.settle(batch, id, Settled::Unjudged(error)),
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
            return self.settle(batch, id, Settled::Unjudged(fault(retry.reason)));
        }
        let prepared = match self.register(retry.draft) {
            Ok(prepared) => prepared,
            Err(mut error) => {
                error
                    .0
                    .push(Diagnostic::warning(&code::NOT_MEASURED, retry.reason));
                return self.settle(batch, id, Settled::Unjudged(error));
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
    fn settled(self, driver: &Driver<'_, '_>) -> Result<Settled, Failure> {
        let receipt = self.retired.finished();
        let result = match &receipt.ended {
            Ended::Exited(status) if receipt.left == 0 => {
                let measured = self.measure();
                let exit = status
                    .code()
                    .and_then(|code| u8::try_from(code).ok())
                    .ok_or_else(|| fault("unreadable worker exit"));
                let packet = exit.and_then(|exit| {
                    let packet = reports::Packet::read(
                        self.report,
                        (&self.run, &self.target),
                        exit,
                        self.warnings,
                        receipt.temp.clone(),
                        receipt.cap_at_peak,
                    )?;
                    if !packet.has_target() {
                        return Ok(packet);
                    }
                    if !reports::exact_leaf(&packet.worker, self.part.as_deref(), exit) {
                        return Err(fault("the worker did not report its exact leaf"));
                    }
                    Ok(packet)
                });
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
