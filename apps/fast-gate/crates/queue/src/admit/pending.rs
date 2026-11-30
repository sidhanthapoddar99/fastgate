//! Ticket publication and one planning attempt, shared by both admission APIs.

use super::above_bound;
use super::{Queue, Request, WaitFor, cancelled, internal, replan_after_cache, within, would_wait};
use crate::lease::Lease;
use crate::model::{self, Registration, Ticket, now_ms};
use crate::schedule::Verdict;
use crate::store::{Admission, TicketFile};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use std::time::{Duration, Instant};

pub(super) struct Pending {
    pub(super) ticket: Ticket,
    file: TicketFile,
    slice: Option<crate::scope::Slice>,
    disk_reader: crate::disk::ProbeReader,
    started: Instant,
}

pub(super) enum Step {
    Granted(Box<Lease>),
    Waits(Verdict, Duration),
}

impl Queue {
    /// Waits in the queue for `req`'s own lease.
    pub(super) fn take(
        &self,
        req: Request,
        parent: Option<model::Registration>,
        waiting_for: WaitFor<'_>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<Lease> {
        let pending = self.publish(req, parent, waiting_for, Default::default())?;
        loop {
            match self.attempt(&pending, waiting_for)? {
                Step::Granted(lease) => return Ok(*lease),
                Step::Waits(reason, poll) => {
                    waiting(&reason);
                    std::thread::sleep(poll);
                }
            }
        }
    }

    pub(super) fn publish(
        &self,
        req: Request,
        parent: Option<Registration>,
        waiting_for: WaitFor<'_>,
        outputs: crate::jobs::output::OutputBindings,
    ) -> Result<Pending> {
        let started = Instant::now();
        waiting_for.check(&req.run)?;
        let deadline = waiting_for.mode().deadline();
        let slice = match parent {
            Some(_) => None,
            None => crate::bounded_io::within(deadline, || self.choose_slice(&req.run))?,
        };
        let mut own = crate::bounded_io::within(deadline, || self.ticket(req, slice.as_ref()))?;
        own.parent = parent;
        own.output_bindings = outputs;
        if own.parent.is_some() {
            own.bounds.clear();
        }
        let disk_reader = crate::disk::ProbeReader::default();
        if let Some(policy) = &own.disk {
            crate::bounded_io::within(deadline, || policy.reclaim(&self.store, &disk_reader));
        }
        let run = own.run.clone();
        let admission = waiting_for.admission(&self.store, &run)?;
        self.store
            .check_job_wait(&admission, &run, &own.who.worktree, waiting_for.job())?;
        self.store.recover_memory(&admission)?;
        self.register(&admission, &run)?;
        if own.ask.alone {
            own.needs.push(model::ALONE.to_owned());
        }
        // The run arrives now, under the lock, in the order every run arrives in.
        own.seq = self.store.next_seq(&admission)?;
        own.ledger_root = self.store.jobs().map(|ledger| ledger.root_id().to_owned());
        own.registered_tick = Some(model::boot_ms());
        own.deadline_tick = waiting_for
            .job()
            .map(crate::jobs::lifecycle::Job::deadline_tick);
        own.asked_at_ms = now_ms();
        waiting_for.check(&run)?;
        let file = if let Some(job) = waiting_for.job() {
            let end = deadline.expect("every job has a deadline");
            admission
                .release()
                .map_err(|error| internal(&error.to_string()))?;
            let prepared = self.store.stage_ticket(&own, end)?;
            let admission = waiting_for.admission(&self.store, &run)?;
            self.store
                .check_job_wait(&admission, &run, &own.who.worktree, Some(job))?;
            self.register(&admission, &run)?;
            waiting_for.check(&run)?;
            let file = self.store.commit_ticket(&admission, &own, prepared)?;
            admission
                .release()
                .map_err(|error| internal(&error.to_string()))?;
            file.sync(end)?;
            file
        } else {
            let file = self.store.write_ticket(&admission, &own)?;
            admission
                .release()
                .map_err(|error| internal(&error.to_string()))?;
            file
        };
        Ok(Pending {
            ticket: own,
            file,
            slice,
            disk_reader,
            started,
        })
    }

    pub(super) fn attempt(&self, pending: &Pending, waiting_for: WaitFor<'_>) -> Result<Step> {
        let run = &pending.ticket.run;
        let deadline = waiting_for.mode().deadline();
        // Probe disk outside the admission transaction.
        waiting_for.check(run)?;
        let disk = crate::bounded_io::within(deadline, || -> Result<_> {
            let outside = self.store.scan()?;
            let disk = crate::disk::ProbeSet::for_waiter(
                &pending.disk_reader,
                pending.ticket.disk.as_ref(),
                outside.tickets.iter().filter_map(|peer| peer.disk.as_ref()),
            );
            Ok((
                disk,
                !outside.retiring.is_empty() || outside.output_recovery_due,
            ))
        });
        waiting_for.check(run)?;
        let (disk, recovery_due) = disk?;
        let a = waiting_for.admission(&self.store, run)?;
        let step =
            crate::bounded_io::within(deadline, || self.step(&a, pending, waiting_for, &disk));
        // A granted lease outlives the ticket. The latter is unlinked under the admission lock.
        if matches!(&step, Ok(Step::Granted(_))) {
            pending.file.remove();
        }
        drop(a);
        if recovery_due || matches!(&step, Ok(Step::Granted(_))) {
            let store = self.store.clone();
            let _ = std::thread::Builder::new().spawn(move || store.cleanup());
        }
        step
    }

    fn step(
        &self,
        a: &Admission,
        pending: &Pending,
        waiting_for: WaitFor<'_>,
        disk: &crate::disk::ProbeSet,
    ) -> Result<Step> {
        let t = &pending.ticket;
        self.store
            .check_job_wait(a, &t.run, &t.who.worktree, waiting_for.job())?;
        if waiting_for.job().is_some() && self.store.read_ticket(&t.run)?.as_ref() != Some(t) {
            return Err(internal("the job's ticket changed before admission"));
        }
        // An enclosing limit can change after a ticket is published.
        if let Some(why) = above_bound(t)? {
            return Err(Box::new(Diagnostic::error(
                &code::NEVER_FITS,
                format!("run {}: {why}", t.run),
            )));
        }
        let (scan, plan) = replan_after_cache(&self.store, a, t, || self.plan_with(a, t, disk))?;
        if scan.cancels.contains(&t.run) {
            if waiting_for.job().is_none() {
                pending.file.remove();
                self.store.clear_cancel(&t.run)?;
            }
            return Err(cancelled(&t.run));
        }
        waiting_for.check(&t.run)?;
        match plan.verdict(&t.run).cloned() {
            Some(Verdict::Granted { threads, memory }) => {
                let t = within::project_claim(t.clone(), &scan)?;
                let floor = scan
                    .leases
                    .iter()
                    .filter_map(|l| l.lease.kept)
                    .map(|k| k.floor);
                let mut lease = self.grant(
                    a,
                    (t, threads, memory),
                    floor.max().unwrap_or(0),
                    pending.started,
                    waiting_for.job(),
                )?;
                lease.slice = pending.slice.clone();
                Ok(Step::Granted(Box::new(lease)))
            }
            Some(v @ Verdict::Waits { .. }) => {
                let Some(poll) = waiting_for.mode().poll() else {
                    return Err(would_wait(&t.run, &v));
                };
                pending.file.touch()?;
                Ok(Step::Waits(v, poll))
            }
            None => Err(internal("the plan left out the run that asked")),
        }
    }
}
