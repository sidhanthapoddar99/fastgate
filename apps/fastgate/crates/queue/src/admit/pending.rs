//! Ticket publication and one planning attempt, shared by both admission APIs.

use super::above_bound;
use super::{Queue, Request, WaitFor, cache_shortfall, cancelled, internal, within, would_wait};
use crate::lease::Lease;
use crate::model::{self, Grant, Registration, Ticket, now_ms};
use crate::schedule::{Reason, Verdict};
use crate::store::{Admission, TicketFile};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

mod reclaim;

pub(super) struct Pending {
    pub(super) ticket: Ticket,
    file: TicketFile,
    slice: Option<crate::scope::Slice>,
    disk_reader: crate::disk::ProbeReader,
    started: Instant,
    last_wait: Option<String>,
    reclaims: reclaim::Attempts,
    last_disk_sweep: Cell<Option<Instant>>,
}

pub(super) enum Step {
    Granted(Box<Lease>),
    Waits(Verdict, Duration),
}

enum Planned {
    Grant(Box<Offer>),
    Wait(Verdict),
}

/// Each reclaim path gets at most one replan before the caller must wait or refuse.
#[derive(Default)]
struct ReclaimPass {
    replanned_cgroup: bool,
    tried_ram_cache: bool,
}

impl Pending {
    fn cgroup_wait(&mut self, cause: &Reason, pass: &mut ReclaimPass) -> Result<(String, bool)> {
        let may_reclaim =
            self.ticket.who.class != model::Class::Speculative && !pass.replanned_cgroup;
        if may_reclaim && matches!(cause, Reason::Cgroup { .. }) {
            self.file.touch()?;
        }
        let (why, replan) = self.reclaims.describe(cause, may_reclaim);
        self.last_wait = Some(why.clone());
        pass.replanned_cgroup |= replan;
        Ok((why, replan))
    }
}

#[derive(PartialEq, Eq)]
struct Offer {
    ticket: Ticket,
    threads: u32,
    memory: u64,
    kept: model::Kept,
    floor: u64,
    newest_grant: Option<u64>,
}

impl Offer {
    fn record(&self, order: u64) -> model::Lease {
        model::Lease {
            kept: self.ticket.parent.is_none().then_some(self.kept),
            ticket: self.ticket.clone(),
            grant: Grant {
                threads: self.threads,
                memory: self.memory,
                at_ms: now_ms(),
                order: Some(order),
            },
        }
    }
}

impl Queue {
    /// Waits in the queue for `req`'s own lease.
    pub(super) fn take(
        &self,
        req: Request,
        parent: Option<model::Registration>,
        waiting_for: WaitFor<'_>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        let mut pending = self.publish(req, parent, waiting_for, Default::default())?;
        loop {
            match self.attempt(&mut pending, waiting_for)? {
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
        mut req: Request,
        parent: Option<Registration>,
        waiting_for: WaitFor<'_>,
        outputs: crate::jobs::output::OutputBindings,
    ) -> Result<Pending> {
        let started = Instant::now();
        waiting_for.check(&req.run)?;
        // A verified child is part of the same speculative tree, never its competitor.
        if self
            .parent
            .as_ref()
            .is_some_and(|parent| parent.speculative)
        {
            req.class = model::Class::Speculative;
        }
        let _foreground = self.fence_request(&req, parent.as_ref())?;
        let deadline = waiting_for.mode().deadline();
        if parent.is_none() {
            self.check_child_request(&req)?;
        }
        let slice = match parent {
            Some(_) => None,
            None => crate::bounded_io::within(deadline, || self.choose_slice(&req.run))?,
        };
        if req.class == model::Class::Speculative && parent.is_none() && slice.is_none() {
            return Err(super::speculative::refuse(
                &req.run,
                "an owned scope is unavailable",
            ));
        }
        let mut own = crate::bounded_io::within(deadline, || self.ticket(req, slice.as_ref()))?;
        if own.who.class == model::Class::Speculative {
            own.needs.push(model::SPECULATIVE_GRANT.to_owned());
        }
        own.parent = parent;
        own.output_bindings = outputs;
        if !own.ask.claims_only() {
            let mode = if self.application != super::Application::Explicit
                || waiting_for.job().is_some()
                || self.parent.is_some()
            {
                model::APPLICATION_GRANT
            } else {
                model::EXPLICIT_SHARE
            };
            own.needs.push(mode.to_owned());
        }
        if own.supplemental_parent().is_some() {
            own.bounds.clear();
        } else if let Some(parent) = &self.parent {
            parent.place(slice.as_ref())?;
            own.parent = Some(parent.registration.clone());
            own.needs.push(model::CHILD_ALLOCATION.to_owned());
            if self.application == super::Application::Compiler {
                own.needs.push(model::COMPILER_CPU.to_owned());
            }
            if !own.bounds.contains(&parent.dir) {
                own.bounds.push(parent.dir.clone());
            }
        }
        let disk_reader = crate::disk::ProbeReader::default();
        if own.who.class != model::Class::Speculative
            && let Some(policy) = &own.disk
        {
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
            last_wait: None,
            reclaims: reclaim::Attempts::default(),
            last_disk_sweep: Cell::new(None),
        })
    }

    pub(super) fn attempt(&self, pending: &mut Pending, waiting_for: WaitFor<'_>) -> Result<Step> {
        self.attempt_once(pending, waiting_for)
            .map_err(|mut fault| {
                if fault.code.id == waiting_for.deadline_code().id
                    && let Some(why) = &pending.last_wait
                    && waiting_for
                        .mode()
                        .deadline()
                        .is_some_and(|end| Instant::now() >= end)
                {
                    fault.cause = format!(
                        "job {} last saw that {why} before the admission deadline expired",
                        pending.ticket.run
                    );
                }
                fault
            })
    }

    fn attempt_once(&self, pending: &mut Pending, waiting_for: WaitFor<'_>) -> Result<Step> {
        let run = &pending.ticket.run;
        let deadline = waiting_for.mode().deadline();
        // Probe disk outside the admission transaction.
        waiting_for.check(run)?;
        let (disk, recovery_due) =
            crate::bounded_io::within(deadline, || self.probe_waiter(pending))?;
        waiting_for.check(run)?;
        let step =
            crate::bounded_io::within(deadline, || self.commit_offer(pending, waiting_for, &disk));
        if recovery_due || matches!(&step, Ok(Step::Granted(_))) {
            let store = self.store.clone();
            let _ = std::thread::Builder::new().spawn(move || store.cleanup());
        }
        step
    }

    fn probe_waiter(&self, pending: &Pending) -> Result<(crate::disk::ProbeSet, bool)> {
        let outside = self.store.scan()?;
        let returned: Vec<_> = outside.returned_tickets().collect();
        let observe = || {
            crate::disk::ProbeSet::for_waiter(
                &pending.disk_reader,
                pending.ticket.disk.as_ref(),
                outside
                    .tickets
                    .iter()
                    .chain(&returned)
                    .filter_map(|peer| peer.disk.as_ref()),
            )
        };
        let mut disk = observe();
        if pending.ticket.who.class != model::Class::Speculative
            && let Some(policy) = pending.ticket.disk.as_ref()
            && pending
                .last_disk_sweep
                .get()
                .is_none_or(|time| time.elapsed() >= Duration::from_secs(30))
        {
            let goals = disk.incremental_goals(
                policy,
                &outside.disk_reserves,
                self.limits.sweep_all_incremental,
            );
            if !goals.is_empty() {
                pending.last_disk_sweep.set(Some(Instant::now()));
                self.sweep_for_disk(pending, goals);
                disk = observe();
            }
        }
        Ok((
            disk,
            !outside.retiring.is_empty() || outside.output_recovery_due,
        ))
    }

    fn sweep_for_disk(
        &self,
        pending: &Pending,
        goals: std::collections::BTreeMap<u64, crate::builds::sweep::Goal>,
    ) {
        let store = self.store.clone();
        let run = pending.ticket.run.clone();
        let checkout = pending.ticket.who.worktree.clone();
        let cap = crate::bounded_io::MonotonicDeadline::after(Duration::from_secs(10))
            .expect("bounded Cargo sweep window");
        let result = crate::bounded_io::cache_before(cap, move || {
            crate::builds::sweep::pressure(&store, &run, &checkout, &goals);
            Ok(())
        });
        if let Err(error) = result {
            eprintln!(
                "fastgate: run {}: Cargo incremental sweep: {error}",
                pending.ticket.run
            );
        }
    }

    fn commit_offer(
        &self,
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        disk: &crate::disk::ProbeSet,
    ) -> Result<Step> {
        let run = pending.ticket.run.clone();
        let mut reclaims = ReclaimPass::default();
        loop {
            let a = waiting_for.admission(&self.store, &run)?;
            let offer = match self.plan_step(&a, pending, waiting_for, disk)? {
                Planned::Grant(offer) => offer,
                Planned::Wait(reason) => {
                    if let Some(step) =
                        self.after_wait(a, pending, waiting_for, reason, &mut reclaims)?
                    {
                        return Ok(step);
                    }
                    continue;
                }
            };
            let order = self.store.next_seq(&a)?;
            let record = offer.record(order);
            let mut lease = match waiting_for.job() {
                None => {
                    let lease = self.grant(&a, record, offer.floor, pending.started)?;
                    pending.file.remove();
                    lease
                }
                Some(job) => {
                    a.release().map_err(|error| internal(&error.to_string()))?;
                    let end = waiting_for
                        .mode()
                        .deadline()
                        .expect("every job has a deadline");
                    let prepared = self.store.stage_grant(&record, job, end)?;
                    let disk = self.probe_waiter(pending)?.0;
                    let a = waiting_for.admission(&self.store, &run)?;
                    match self.plan_step(&a, pending, waiting_for, &disk)? {
                        Planned::Wait(reason) => {
                            if let Some(step) =
                                self.after_wait(a, pending, waiting_for, reason, &mut reclaims)?
                            {
                                return Ok(step);
                            }
                            continue;
                        }
                        Planned::Grant(current) if current != offer => continue,
                        Planned::Grant(_) => {}
                    }
                    if !self.store.matches_staged_grant(&prepared)? {
                        continue;
                    }
                    waiting_for.check(&run)?;
                    let committed = self.store.install_grant(&a, prepared)?;
                    pending.file.remove();
                    a.release().map_err(|error| internal(&error.to_string()))?;
                    let held = self.store.finish_grant(&run, committed, end)?;
                    Lease::held(self, record, held, pending.started.elapsed(), offer.floor)
                }
            };
            lease.slice = pending.slice.clone();
            return Ok(Step::Granted(Box::new(lease)));
        }
    }

    fn after_wait(
        &self,
        admission: Admission,
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        reason: Verdict,
        reclaims: &mut ReclaimPass,
    ) -> Result<Option<Step>> {
        admission
            .release()
            .map_err(|error| internal(&error.to_string()))?;
        let Verdict::Waits {
            reason: cause,
            place,
        } = &reason
        else {
            return Err(internal("the waiting plan has no refusal"));
        };
        pending.last_wait = Some(crate::view::reason_text(cause));
        waiting_for.check(&pending.ticket.run)?;
        let (why, replan) = pending.cgroup_wait(cause, reclaims)?;
        if replan {
            return Ok(None);
        }
        let short = if pending.ticket.who.class != model::Class::Speculative
            && pending.ticket.allocation_parent().is_none()
        {
            cache_shortfall(&reason)
        } else {
            0
        };
        if short > 0 && !reclaims.tried_ram_cache {
            pending.file.touch()?;
            reclaims.tried_ram_cache = true;
            if crate::builds::idle_for_admission(&self.store, short) {
                return Ok(None);
            }
        }
        let run = &pending.ticket.run;
        waiting_for.check(run)?;
        let poll = waiting_for
            .mode()
            .poll()
            .ok_or_else(|| would_wait(run, *place, &why))?;
        pending.file.touch()?;
        Ok(Some(Step::Waits(reason, poll)))
    }

    fn plan_step(
        &self,
        a: &Admission,
        pending: &Pending,
        waiting_for: WaitFor<'_>,
        disk: &crate::disk::ProbeSet,
    ) -> Result<Planned> {
        let t = &pending.ticket;
        self.store
            .check_job_wait(a, &t.run, &t.who.worktree, waiting_for.job())?;
        if waiting_for.job().is_some() && self.store.read_ticket(&t.run)?.as_ref() != Some(t) {
            return Err(internal("the job's ticket changed before admission"));
        }
        self.verify_child_ticket(t)?;
        // An enclosing limit can change after a ticket is published.
        if let Some(why) = above_bound(t)? {
            return Err(Box::new(Diagnostic::error(
                &code::NEVER_FITS,
                format!("run {}: {why}", t.run),
            )));
        }
        let (scan, plan) = self.plan_with(a, t, disk)?;
        if scan.cancels.contains(&t.run) {
            let preempted = t.who.class == model::Class::Speculative
                && self.store.foreground_preempted(&t.registration())?;
            if waiting_for.job().is_none() {
                pending.file.remove();
                self.store.clear_cancel(&t.run)?;
            }
            if preempted {
                return Err(Diagnostic::error(
                    &code::FOREGROUND_PREEMPTED,
                    format!("foreground work preempted run {} before admission", t.run),
                )
                .into());
            }
            return Err(cancelled(&t.run));
        }
        waiting_for.check(&t.run)?;
        self.store.check_child_waiter(&scan, t)?;
        match plan.verdict(&t.run).cloned() {
            Some(Verdict::Granted { threads, memory }) => {
                let ticket = within::project_claim(t.clone(), &scan)?;
                let kept = self.limits.budget(&self.machine()?)?.kept();
                let floor = scan
                    .leases
                    .iter()
                    .filter_map(|l| l.lease.kept)
                    .map(|k| k.floor)
                    .max()
                    .unwrap_or(0)
                    .max(kept.floor);
                Ok(Planned::Grant(Box::new(Offer {
                    ticket,
                    threads,
                    memory,
                    kept,
                    floor,
                    newest_grant: scan
                        .leases
                        .iter()
                        .filter_map(|lease| lease.lease.grant.order)
                        .max(),
                })))
            }
            Some(v @ Verdict::Waits { .. }) => Ok(Planned::Wait(v)),
            None => Err(internal("the plan left out the run that asked")),
        }
    }
}
