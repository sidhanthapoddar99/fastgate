//! Ticket publication and one planning attempt.

mod counted;
mod recovery;
mod settling;
mod window;

use super::above_bound;
use super::{Queue, Request, WaitFor, cache_shortfall, cancelled, internal, within, would_wait};
use crate::lease::Lease;
use crate::store::{Admission, TicketFile};
use fastgate_base::time::{millis, now_ms};
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{self, Grant, Registration, Ticket};
use fastgate_schedule::schedule::{self, Patience, Reason, Verdict, share};
use std::time::{Duration, Instant};

/// How long a run that does not wait may clean up what holds the machine before it leaves.
const REFUSED_CLEANUP: Duration = Duration::from_secs(2);

/// How long the first of several runs gives the others to register.
const REGISTER: Duration = Duration::from_millis(80);

pub(super) struct Pending {
    pub(super) ticket: Ticket,
    /// How fast it runs, also when the planner is not told.
    pace: Option<model::Pace>,
    file: TicketFile,
    slice: Option<crate::scope::Slice>,
    disk_reader: crate::disk::ProbeReader,
    started: Instant,
    last_wait: Option<String>,
    inventory: Option<u64>,
    /// Polling a stalled slice must not evict another checkout on every attempt.
    tried_slice_cache: bool,
    saving_ram: std::sync::Weak<()>,
    tried: Option<(u64, Instant)>,
    not_ended: super::NotEnded,
    settling: settling::Settling,
    counted: counted::Counted,
}

pub(super) enum Step {
    Granted(Box<Lease>),
    Waits(Verdict, Duration),
    Recover(Reason),
}

enum Planned {
    Grant(Box<Offer>),
    Wait(Verdict),
    Reclaim(u64),
    /// A window of CPU readings could start the run on more threads.
    Measure,
}

#[derive(PartialEq, Eq)]
struct Offer {
    ticket: Ticket,
    start: Option<model::Start>,
    threads: u32,
    memory: u64,
    unsplit: Option<u64>,
    kept: model::Kept,
    reserve: model::Kept,
}

impl Offer {
    fn record(&self, order: u64) -> model::Lease {
        let mut ticket = self.ticket.clone();
        ticket.ask = ticket.ask.granted(self.memory);
        if crate::machine::measures_runner_slice() {
            ticket.ask.allow_samples(self.memory);
        }
        model::Lease {
            kept: self.ticket.parent.is_none().then_some(self.kept),
            ticket,
            grant: Grant {
                start: self.start,
                reserve: Some(self.reserve),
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
        let mut pending = self.publish(req, parent, waiting_for)?;
        self.let_others_register(&pending.ticket, waiting_for)?;
        let taken = self.wait_for_turn(&mut pending, waiting_for, waiting);
        let left = std::mem::take(&mut pending.not_ended).into_values();
        match taken {
            Ok(mut lease) => {
                lease.not_ended = left.collect();
                Ok(lease)
            }
            Err(mut refusal) => {
                for left in left {
                    refusal.notes.push(left.cause);
                    refusal.notes.extend(left.notes);
                }
                Err(refusal)
            }
        }
    }

    fn wait_for_turn(
        &self,
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> Result<Lease> {
        loop {
            match self.attempt(pending, waiting_for)? {
                Step::Granted(lease) => return Ok(*lease),
                Step::Recover(reason) => self.reclaim(pending, waiting_for, &reason)?,
                Step::Waits(reason, poll) => {
                    waiting(&reason);
                    fastgate_base::trace::record_poll_wakeup();
                    std::thread::sleep(poll);
                }
            }
        }
    }

    /// Runs an agent starts together register a few milliseconds apart, and the first to plan would
    /// take every thread for its whole life. So a long suite that would share them waits once, for
    /// a moment, when nothing holds a lease yet.
    fn let_others_register(&self, own: &Ticket, waiting_for: WaitFor<'_>) -> Result<()> {
        let Some(pace) = share::flexible(own).filter(|pace| pace.wall_ms >= share::LONG_MS) else {
            return Ok(());
        };
        let widest = self.machine()?.threads.min(own.ask.threads_max);
        if pace.leaves_idle(widest) && self.store.scan()?.leases.is_empty() {
            #[cfg(test)]
            tests::HELD.with(|held| held.set(held.get() + 1));
            std::thread::sleep(REGISTER);
        }
        waiting_for.check(&own.run)
    }

    pub(super) fn publish(
        &self,
        req: Request,
        parent: Option<Registration>,
        waiting_for: WaitFor<'_>,
    ) -> Result<Pending> {
        let started = Instant::now();
        waiting_for.check(&req.run)?;
        let deadline = waiting_for.mode().deadline();
        if parent.is_none() {
            self.check_child_request(&req)?;
        }
        let slice = match parent {
            Some(_) => None,
            None => fastgate_base::bounded_io::within(deadline, || self.choose_slice(&req.run))
                .map_err(|fault| late(fault, waiting_for, &req.run, None))?,
        };
        let run = req.run.clone();
        let mut own =
            fastgate_base::bounded_io::within(deadline, || self.ticket(req, slice.as_ref()))
                .map_err(|fault| late(fault, waiting_for, &run, None))?;
        own.parent = parent;
        // The planner may keep a suite of known pace waiting for a better width, but for half its
        // time at most, so it still starts when the wait brings nothing. One whose half is shorter
        // than the longest wait for a floor takes the width it is offered.
        let patience = deadline.map(|end| end.saturating_duration_since(started));
        let patience = patience.unwrap_or_default();
        let starves = Duration::from_millis(own.policy.starve_after_ms);
        let known = millis(crate::sizing::known_for(starves, patience));
        let half = millis(patience / 2);
        let pace = own.pace;
        own.pace = own.pace.filter(|_| half > schedule::SETTLE_MOST_MS);
        own.wider_ms = own.pace.map(|_| known);
        if let Some(growth) = &mut own.ask.grow {
            growth.known_ms = known;
        }
        // It waits for half its time at most, and one that cannot wait starts at once. Others wait for
        // its build either way. One in the grant of another run holds threads of that grant.
        let roots = own.parent.is_none() && self.parent.is_none();
        own.builds = own.builds.take().filter(|_| roots);
        if let Some(builds) = &mut own.builds {
            builds.patience_ms = half;
        }
        if !own.ask.claims_only() {
            let mode = if self.application != super::Application::Explicit || self.parent.is_some()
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
            if !own.bounds.contains(&parent.dir) {
                own.bounds.push(parent.dir.clone());
            }
        }
        let disk_reader = crate::disk::ProbeReader::default();
        if let Some(policy) = &own.disk {
            fastgate_base::bounded_io::within(deadline, || {
                crate::disk::reclaim(policy, &self.store, &disk_reader)
            });
        }
        let run = own.run.clone();
        let admission = waiting_for.admission(&self.store, &run)?;
        self.store.recover_memory(&admission)?;
        self.register(&admission, &run)?;
        if own.ask.alone {
            own.needs.push(model::ALONE.to_owned());
        }
        // The run arrives now, under the lock, in the order every run arrives in.
        own.seq = self.store.next_seq(&admission)?;
        own.ledger_root = Some(self.store.root_id().to_owned());
        own.registered_tick = crate::clock::boot_ms();
        own.asked_at_ms = now_ms();
        waiting_for.check(&run)?;
        let file = self.store.write_ticket(&admission, &own)?;
        admission
            .release()
            .map_err(|error| internal(&error.to_string()))?;
        Ok(Pending {
            ticket: own,
            pace,
            file,
            slice,
            disk_reader,
            started,
            last_wait: None,
            inventory: None,
            tried_slice_cache: false,
            saving_ram: std::sync::Weak::new(),
            tried: None,
            not_ended: super::NotEnded::new(),
            settling: settling::Settling::default(),
            counted: counted::Counted::default(),
        })
    }

    pub(super) fn attempt(&self, pending: &mut Pending, waiting_for: WaitFor<'_>) -> Result<Step> {
        self.attempt_once(pending, waiting_for).map_err(|fault| {
            let why = pending.last_wait.as_deref();
            late(fault, waiting_for, &pending.ticket.run, why)
        })
    }

    fn attempt_once(&self, pending: &mut Pending, waiting_for: WaitFor<'_>) -> Result<Step> {
        let run = &pending.ticket.run;
        let deadline = waiting_for.mode().deadline();
        waiting_for.check(run)?;
        // Ends the trees the last scan claimed, before this attempt reads the machine or takes
        // the admission lock. It acts only on leases whose own claim proved them abandoned, so it
        // runs whatever this waiter's own checks then find, within the waiter's deadline.
        fastgate_base::bounded_io::within(deadline, || self.store.sweep_orphans());
        // Probe disk outside the admission transaction.
        let (disk, recovery_due, may_recover) =
            fastgate_base::bounded_io::within(deadline, || self.probe_waiter(pending))?;
        pending.inventory = may_recover;
        if let Some(reason) = disk.holding(&pending.ticket) {
            return Err(self.stopped_by(&reason));
        }
        waiting_for.check(run)?;
        let step = fastgate_base::bounded_io::within(deadline, || {
            self.commit_offer(pending, waiting_for, &disk)
        });
        let no_wait = waiting_for.mode().poll().is_none();
        // Service recovery replans immediately. A background sweep here could
        // hold the cleanup lock when the final refusal needs it, then die on exit.
        if no_wait && matches!(&step, Ok(Step::Recover(_))) {
            return step;
        }
        if recovery_due && no_wait && step.is_err() {
            // A refused run that does not wait exits now and ends its threads, so it cleans here.
            let end = Instant::now() + REFUSED_CLEANUP;
            fastgate_base::bounded_io::within(Some(end), || self.store.cleanup());
        } else if recovery_due || matches!(&step, Ok(Step::Granted(_))) {
            let store = self.store.clone();
            let _ = std::thread::Builder::new().spawn(move || store.cleanup());
        }
        step
    }

    fn probe_waiter(
        &self,
        pending: &Pending,
    ) -> Result<(crate::disk::ProbeSet, bool, Option<u64>)> {
        let outside = self.store.scan()?;
        let may_recover = (self.reclaim_services.is_some()
            && pending.ticket.allocation_parent().is_none()
            && (!outside.unattended.is_empty() || !outside.retiring.is_empty()))
        .then(|| {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut hash = DefaultHasher::new();
            for live in &outside.leases {
                live.lease.ticket.seq.hash(&mut hash);
            }
            outside.unattended.hash(&mut hash);
            outside.retiring.hash(&mut hash);
            hash.finish()
        });
        let returned: Vec<_> = outside.returned_tickets().collect();
        let disk = crate::disk::ProbeSet::for_launch(
            &pending.disk_reader,
            pending.ticket.disk.as_ref(),
            outside
                .tickets
                .iter()
                .chain(&returned)
                .filter_map(|peer| peer.disk.as_ref()),
        );
        Ok((disk, !outside.retiring.is_empty(), may_recover))
    }

    fn commit_offer(
        &self,
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        disk: &crate::disk::ProbeSet,
    ) -> Result<Step> {
        let run = pending.ticket.run.clone();
        let mut tried_ram_cache = false;
        let mut allow_idle = true;
        let mut windows = 0;
        loop {
            let a = waiting_for.admission(&self.store, &run)?;
            let offer =
                match self.plan_step(&a, pending, waiting_for, disk, (windows, allow_idle))? {
                    Planned::Grant(offer) => offer,
                    Planned::Reclaim(short) => {
                        a.release().map_err(|error| internal(&error.to_string()))?;
                        pending.file.touch()?;
                        allow_idle = !tried_ram_cache
                            && crate::builds::idle_for_admission(
                                &self.store,
                                short,
                                None,
                                self.save_build,
                                &mut pending.saving_ram,
                            );
                        tried_ram_cache = true;
                        continue;
                    }
                    Planned::Measure => {
                        a.release().map_err(|error| internal(&error.to_string()))?;
                        crate::store::wait_for_window();
                        windows += 1;
                        continue;
                    }
                    Planned::Wait(reason) => {
                        if let Some(step) =
                            self.after_wait(a, pending, waiting_for, reason, &mut tried_ram_cache)?
                        {
                            return Ok(step);
                        }
                        continue;
                    }
                };
            return self.start_offer(&a, pending, &offer);
        }
    }

    fn start_offer(&self, a: &Admission, pending: &mut Pending, offer: &Offer) -> Result<Step> {
        let record = offer.record(self.store.next_seq(a)?);
        let counted = std::mem::take(&mut pending.counted);
        let held = (offer.threads, offer.memory);
        let widths = counted.started(pending.ticket.registered_tick, held);
        let since = (pending.started, widths);
        let mut lease = self.grant(a, record, offer.reserve.floor, since)?;
        pending.file.remove();
        lease.slice = pending.slice.clone();
        lease.unsplit = offer.unsplit;
        Ok(Step::Granted(Box::new(lease)))
    }

    fn after_wait(
        &self,
        admission: Admission,
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        reason: Verdict,
        tried_ram_cache: &mut bool,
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
        let why = fastgate_schedule::reason::reason_text(cause);
        pending.last_wait = Some(why.clone());
        waiting_for.check(&pending.ticket.run)?;
        let short = if pending.ticket.allocation_parent().is_none() {
            cache_shortfall(&reason)
        } else {
            0
        };
        let limit = match cause {
            Reason::Cgroup { dir, .. } => Some(dir.as_path()),
            _ => None,
        };
        if short > 0 && !*tried_ram_cache && !(limit.is_some() && pending.tried_slice_cache) {
            pending.file.touch()?;
            *tried_ram_cache = true;
            if crate::builds::idle_for_admission(
                &self.store,
                short,
                limit,
                self.save_build,
                &mut pending.saving_ram,
            ) {
                pending.tried_slice_cache |= limit.is_some();
                return Ok(None);
            }
        }
        waiting_for.check(&pending.ticket.run)?;
        if pending.recovery_due(cause, waiting_for.mode().poll().is_some()) {
            return Ok(Some(Step::Recover(cause.clone())));
        }
        let run = &pending.ticket.run;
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
        pending: &mut Pending,
        waiting_for: WaitFor<'_>,
        disk: &crate::disk::ProbeSet,
        (windows, allow_idle): (u32, bool),
    ) -> Result<Planned> {
        let t = &pending.ticket;
        self.verify_child_ticket(t)?;
        // An enclosing limit can change after a ticket is published.
        if let Some(why) = above_bound(t)? {
            return Err(Box::new(Diagnostic::error(
                &code::NEVER_FITS,
                format!("run {}: {why}", t.run),
            )));
        }
        let patience = patience(waiting_for, pending.settling.waited(Instant::now()));
        let (scan, plan, machine, short) =
            self.plan_with(a, t, (patience, windows > 0, allow_idle), disk)?;
        if scan.cancels.contains(&t.run) {
            pending.file.remove();
            self.store.clear_cancel(&t.run)?;
            return Err(cancelled(&t.run));
        }
        waiting_for.check(&t.run)?;
        self.store.check_child_waiter(&scan, t)?;
        let seen = (&scan, &plan, &machine);
        let mode = (waiting_for.mode(), patience, windows);
        if self.window_could_widen(pending, mode, seen, disk)? {
            return Ok(Planned::Measure);
        }
        let saw = schedule::saw(&machine, &scan.leases, None);
        pending.counted.look(crate::clock::boot_ms(), saw);
        match plan.verdict(&t.run).cloned() {
            Some(Verdict::Granted { .. }) if short > 0 => Ok(Planned::Reclaim(short)),
            Some(Verdict::Granted {
                start,
                threads,
                memory,
                unsplit,
                reserve,
            }) => {
                let mut ticket = within::project_claim(t.clone(), &scan)?;
                if self.limits.lends {
                    ticket.ask.borrow_by_measure();
                }
                if let Some(current) = scan.current {
                    crate::store::reserve::refresh(&mut ticket, current);
                }
                let budget = ticket.policy.budget(&machine);
                ticket.ask.grow_as_started(budget.threads);
                let kept = budget.kept();
                Ok(Planned::Grant(Box::new(Offer {
                    start,
                    kept: ticket.policy.shared.unwrap_or(kept),
                    ticket,
                    threads,
                    memory,
                    unsplit,
                    reserve,
                })))
            }
            Some(v @ Verdict::Waits { .. }) => {
                pending.settling.note(&v, Instant::now());
                pending.counted.waits();
                Ok(Planned::Wait(v))
            }
            None => Err(internal("the plan left out the run that asked")),
        }
    }
}

/// How long a run that `waited` for its floor may still wait for it. One that has to start sooner
/// than the longest such wait may take, or leave, takes the width it is offered.
fn patience(waiting_for: WaitFor<'_>, waited: Duration) -> Patience {
    let settled = Instant::now().checked_add(Duration::from_millis(schedule::SETTLE_MOST_MS));
    match waiting_for.mode().deadline() {
        Some(end) if settled.is_some_and(|settled| settled < end) => {
            Patience::Since(u64::try_from(waited.as_millis()).unwrap_or(u64::MAX))
        }
        _ => Patience::None,
    }
}

/// The answer of a waiter whose time ran out, wherever that happened. Its own deadline also stops
/// a read of the queue or the machine, and that is no fault of the files.
fn late(
    mut fault: Box<Diagnostic>,
    waiting_for: WaitFor<'_>,
    run: &fastgate_base::RunId,
    last_wait: Option<&str>,
) -> Box<Diagnostic> {
    if waiting_for
        .mode()
        .deadline()
        .is_none_or(|end| Instant::now() < end)
    {
        return fault;
    }
    let stopped_read = fastgate_base::bounded_io::read_timeout().to_string();
    let read = [code::QUEUE_IO.id, code::MACHINE_UNREADABLE.id].contains(&fault.code.id);
    if read && fault.cause.ends_with(&stopped_read) {
        let cause = format!("job {run}: the admission deadline expired");
        *fault = Diagnostic::error(&code::COMMAND_NOT_RUN, cause);
    }
    if fault.code.id == code::COMMAND_NOT_RUN.id
        && let Some(why) = last_wait
    {
        fault.cause =
            format!("job {run} last saw that {why} before the admission deadline expired");
    }
    fault
}

#[cfg(test)]
mod tests;
