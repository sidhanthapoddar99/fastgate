//! Drive the exact ready tickets of one compound target through verified retirement.

mod report;

use super::{Driver, Launching, Leaf, Prepared, fault, output_fault, reports};
use crate::frame::{LogDirectory, TargetJob};
use fast_gate_config::JobId;
use fast_gate_diag::Diagnostic;
use fast_gate_queue::jobs::{
    invocation::Close,
    lifecycle::{AdmittedJob, Verdict},
};
use fast_gate_queue::model::Registration;
use fast_gate_queue::{Ended, JobAdmission, QueuedJob, Request, RunId};
use fast_gate_run::folder::Folder;
use fast_gate_run::session::{
    StopReason,
    graph::{Completion, Graph, Observation},
};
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
    Judged(Box<reports::Packet>),
    NotRun(String),
    Stopped(String),
    Unjudged(Failure),
}

impl Settled {
    fn completion(&self) -> Completion {
        match self {
            Self::Judged(packet) if packet.exit == 0 => Completion::Passed,
            Self::Judged(packet) => match &packet.worker.evidence {
                Some(evidence) if evidence.filter_missed => Completion::Filtered,
                Some(evidence) if packet.exit == 1 => {
                    Completion::Failed(evidence.reason.unwrap_or(StopReason::CouldNotRun))
                }
                _ => Completion::Unjudged,
            },
            Self::Unjudged(_) => Completion::Unjudged,
            Self::NotRun(_) => Completion::NotRun,
            Self::Stopped(_) => Completion::Stopped,
        }
    }
}

struct Batch {
    graph: Graph<Registration>,
    registrations: BTreeMap<JobId, Registration>,
    waiting: BTreeMap<JobId, Pending>,
    results: BTreeMap<JobId, Settled>,
}

impl Driver<'_, '_> {
    pub(super) fn parallel(
        &self,
        parent: &str,
        parts: &[String],
        dir: &Folder,
        warnings: Vec<Diagnostic>,
    ) -> Result<reports::Packet, Failure> {
        let started = Instant::now();
        let graph = Graph::select(
            &self.work.loaded.config.graph,
            &[parent.into()],
            self.work.filter,
            self.work.fail_fast,
        )
        .map_err(|name| fault(format!("the selected target {name} has no graph")))?;
        let mut batch = Batch {
            graph,
            registrations: BTreeMap::new(),
            waiting: BTreeMap::new(),
            results: BTreeMap::new(),
        };
        let frozen = self.freeze(&batch.graph, dir)?;
        self.publish(&mut batch, frozen)?;
        self.drive(&mut batch)?;
        report::render(self, parent, parts, dir, batch, warnings, started.elapsed())
    }

    fn freeze(
        &self,
        graph: &Graph<Registration>,
        dir: &Folder,
    ) -> Result<BTreeMap<JobId, (Request, Prepared)>, Failure> {
        let mut plans = BTreeMap::new();
        for id in graph.nodes() {
            let JobId::Part { parent, name } = id else {
                return Err(fault("a job was selected outside the independent parts"));
            };
            let plan = TargetJob {
                selection: self.work.picked.targets.clone(),
                target: parent.clone(),
                part: Some(name.clone()),
                staging: None,
                registration: self.invocation.clone(),
                invocation: self.invocation.clone(),
                logs: LogDirectory::Invocation(dir.identity()),
            };
            let job = self.register(plan, RunId::generate(), Vec::new())?;
            plans.insert(id.clone(), job);
        }
        Ok(plans)
    }

    fn publish(
        &self,
        batch: &mut Batch,
        mut plans: BTreeMap<JobId, (Request, Prepared)>,
    ) -> Result<(), Failure> {
        batch.graph.submit_ready(|id| {
            let (request, plan) = plans
                .remove(id)
                .ok_or_else(|| fault("the ready part has no frozen job"))?;
            let ready = self.ledger.ready_job(&plan.run, self.invocation)?;
            let ticket = self.queue.submit_job(request, &ready)?;
            let registration = ticket.registration().clone();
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
        })
    }

    fn drive(&self, batch: &mut Batch) -> Result<(), Failure> {
        thread::scope(|scope| {
            let (send, receive) = mpsc::channel();
            self.drive_until_settled(batch, &receive, |id, prepared, job| {
                let send = send.clone();
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.run_part(prepared, job)
                        }))
                        .unwrap_or_else(|_| Err(fault("a part supervisor panicked")));
                        let _ = send.send((id, result));
                    })
                    .map_err(output_fault)?;
                Ok(())
            })
            .inspect_err(|_| {
                // Commit the fence before the scope joins any running workers.
                let _ = self.ledger.close_invocation(
                    self.invocation,
                    Close::Stop("a part could not be verified".into()),
                );
            })
        })
    }

    fn drive_until_settled(
        &self,
        batch: &mut Batch,
        receive: &mpsc::Receiver<(JobId, Result<Settled, Failure>)>,
        mut launch: impl FnMut(JobId, Prepared, AdmittedJob) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        while batch.results.len() < batch.registrations.len() {
            self.observe_trigger(batch)?;
            for (id, result) in receive.try_iter() {
                self.settle(batch, id, result.unwrap_or_else(Settled::Unjudged))?;
            }
            self.poll_tickets(batch, &mut launch)?;
            if batch.results.len() < batch.registrations.len() {
                let delay = batch.next_poll();
                if let Ok((id, result)) = receive.recv_timeout(delay) {
                    self.settle(batch, id, result.unwrap_or_else(Settled::Unjudged))?;
                }
            }
        }
        Ok(())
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
                    job, retry_after, ..
                } => {
                    pending.ticket = job;
                    pending.check_at = Instant::now() + retry_after;
                    batch.waiting.insert(id, pending);
                }
                JobAdmission::Granted(job) => {
                    if job.grant().registration != batch.registrations[&id] {
                        return Err(fault("the queue granted a different part registration"));
                    }
                    launch(id, pending.plan, job)?;
                }
                JobAdmission::NotRun(job) => {
                    if job.invocation() != self.invocation
                        || job.id() != &batch.registrations[&id].run
                    {
                        return Err(fault("the queue settled a different part registration"));
                    }
                    let Some(Verdict::NotRun(reason)) = job.result() else {
                        return Err(fault("the closed ticket supplied no verdict"));
                    };
                    self.settle(batch, id, Settled::NotRun(reason.clone()))?;
                }
            }
        }
        Ok(())
    }

    fn run_part(&self, prepared: Prepared, job: AdmittedJob) -> Result<Settled, Failure> {
        match self.start(prepared, job)? {
            Launching::Started(active) => self.retire(active)?.part(),
            Launching::NotRun => Ok(Settled::NotRun("cancelled before launch".into())),
        }
    }

    fn observe_trigger(&self, batch: &mut Batch) -> Result<(), Failure> {
        if batch.graph.stopped().is_some() {
            return Ok(());
        }
        let Some(registration) = self.ledger.failure_trigger(self.invocation)? else {
            return Ok(());
        };
        let id = batch
            .registrations
            .iter()
            .find_map(|(id, handle)| (*handle == registration).then(|| id.clone()))
            .ok_or_else(|| fault("the fail-fast fence names a different part registration"))?;
        batch
            .graph
            .observe(&id, registration, Observation::CaseFailed)
            .map_err(|_| fault("the failing part had already settled"))?;
        Ok(())
    }

    fn settle(&self, batch: &mut Batch, id: JobId, result: Settled) -> Result<(), Failure> {
        self.observe_trigger(batch)?;
        let completed = Observation::Finished(result.completion());
        let close = batch
            .graph
            .observe(&id, batch.registrations[&id].clone(), completed)
            .map_err(|_| fault("received a result for a part that was not active"))?;
        if let Some(reason) = close {
            self.ledger
                .close_invocation(self.invocation, Close::Stop(format!("{id:?}: {reason:?}")))?;
        }
        batch.results.insert(id, result);
        Ok(())
    }
}

impl Batch {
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
    fn part(self) -> Result<Settled, Failure> {
        let ended = &self.retired.finished().ended;
        let result = match ended {
            Ended::Exited(status) if self.retired.finished().left == 0 => {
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
                        self.retired.finished().temp,
                    )?;
                    let rows = packet.worker.document["targets"][0]["parts"].as_array();
                    let expected = rows.is_some_and(|rows| {
                        rows.len() == 1 && rows[0]["name"].as_str() == self.part.as_deref()
                    });
                    let evidence = packet.worker.evidence.as_ref().filter(|evidence| {
                        exit != 0 || (!evidence.filter_missed && evidence.reason.is_none())
                    });
                    if !expected || evidence.is_none() {
                        return Err(fault("the worker did not report its exact part"));
                    }
                    Ok(packet)
                });
                self.retired.finish(reports::verdict(&packet))?;
                return packet.map(|packet| Settled::Judged(Box::new(packet)));
            }
            Ended::Cancelled(None) => Settled::NotRun("cancelled before payload exec".into()),
            Ended::Cancelled(Some(_)) => Settled::Stopped("cancelled after payload exec".into()),
            Ended::NotRun(reason) => Settled::NotRun(reason.clone()),
            _ => Settled::Unjudged(fault("the part has no verified worker report")),
        };
        self.retired
            .finish(Verdict::Unjudged("no judged part report".into()))?;
        Ok(result)
    }
}
