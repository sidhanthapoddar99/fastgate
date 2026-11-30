//! Asking for a share of the machine: take a lease now if the plan grants one, else wait in the
//! queue with a ticket until it does.

mod estimate;
mod plan;
mod validate;
mod wait;
mod within;

use plan::above_bound;
pub(crate) use plan::budget;
pub use plan::plan;
pub(crate) use plan::plan_observed;
use validate::{check_ask, never_starts};
pub use wait::Wait;
use wait::WaitFor;
pub(crate) use within::uncovered;

use crate::jobs::lifecycle::{AdmittedJob, Job};
use crate::lease::{self, Lease};
use crate::machine::{self, Machine};
use crate::model::{self, Ask, Cap, Class, Grant, Limits, Priority, RunId, Ticket, Who, now_ms};
use crate::schedule::{Bound, HoldBy, Plan, Verdict, Waiter};
use crate::store::{Admission, Scan, Store, TicketFile};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// One run's request.
#[derive(Debug, Clone)]
pub struct Request {
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    pub ask: Ask,
    pub cap: Cap,
    pub checkout_cap: Cap,
}

/// An idle tmpfs cache still lowers MemAvailable after its writer's lease disappears.
fn replan_after_cache(
    store: &Store,
    admission: &Admission,
    ticket: &Ticket,
    mut plan: impl FnMut() -> fast_gate_diag::Result<(Scan, Plan)>,
) -> fast_gate_diag::Result<(Scan, Plan)> {
    let initial = plan()?;
    let short = match initial.1.verdict(&ticket.run) {
        Some(Verdict::Waits {
            reason:
                crate::schedule::Reason::Floor {
                    available,
                    floor,
                    need,
                },
            ..
        }) => floor.saturating_add(*need).saturating_sub(*available),
        _ => 0,
    };
    if short > 0
        && !initial.0.cancels.contains(&ticket.run)
        && crate::builds::idle_for_admission(store, admission, short)
    {
        return plan();
    }
    Ok(initial)
}

/// Where the queue reads the machine's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// `/proc` and the cgroup files, read at each check.
    Live,
    /// These numbers, for tests that must not depend on the load of the machine they run on.
    Fixed(Machine),
}

impl Probe {
    pub(crate) fn configured() -> Self {
        #[cfg(feature = "test-machine")]
        if std::env::var_os(crate::store::PRIVATE_QUEUE_ENV)
            .is_some_and(|value| value == "1" || std::path::Path::new(&value).is_absolute())
            && std::env::var_os("FG_TEST_LIVE_MACHINE").is_none()
        {
            let threads = std::thread::available_parallelism()
                .map_or(1, |count| u32::try_from(count.get()).unwrap_or(u32::MAX));
            return Self::Fixed(Machine::fixed(threads, 128 << 30, 128 << 30));
        }
        Self::Live
    }

    pub(crate) fn read(&self) -> fast_gate_diag::Result<Machine> {
        match self {
            Self::Live => machine::probe(),
            Self::Fixed(machine) => Ok(machine.clone()),
        }
    }
}

/// The machine queue in one home, with the global config's limits.
#[derive(Debug, Clone)]
pub struct Queue {
    pub store: Store,
    pub limits: Limits,
    pub probe: Probe,
    /// The program that starts a run's command, and its first arguments, before the launcher's
    /// own arguments and the command. `None` is this program's own `__launch`, which is fast-gate;
    /// a test binary that is not names its own.
    pub launcher: Option<Vec<std::ffi::OsString>>,
    /// Where a run's launcher reads available memory while the run works: `/proc/meminfo`, or a
    /// file of its format a test writes.
    pub meminfo: std::path::PathBuf,
    /// Whether a run's command runs in a systemd scope when the user has a systemd manager. A test
    /// turns it off to run the path a machine without one takes.
    pub scopes: bool,
    /// The cgroups above the asking process on a fixed machine, folders of a test's own; a live
    /// machine reads them from `/proc/self/cgroup`.
    pub cgroups: Vec<PathBuf>,
    /// Output locations known to the caller in addition to the queue and the checkout.
    pub disk_paths: Vec<PathBuf>,
}

/// What one look at the queue decided.
enum Step {
    Granted(Box<Lease>),
    Waits(Verdict, Duration),
}

impl Queue {
    pub fn new(store: Store, limits: Limits) -> Self {
        let probe = Probe::configured();
        // Private CLI fixtures freeze the host snapshot but still exercise the caller's
        // real cgroup limits. Library fixtures can replace these paths with their own.
        let cgroups = match probe {
            Probe::Fixed(_) => machine::cgroup::own()
                .map(|dir| machine::cgroup::ancestors(&dir))
                .unwrap_or_default(),
            Probe::Live => Vec::new(),
        };
        Self {
            store,
            limits,
            probe,
            launcher: None,
            meminfo: machine::MEMINFO.into(),
            scopes: true,
            cgroups,
            disk_paths: Vec::new(),
        }
    }

    /// The machine's state now.
    pub fn machine(&self) -> fast_gate_diag::Result<Machine> {
        self.probe.read()
    }

    /// The machine now, with the CPU it kept busy over the last window, and each lease's own CPU
    /// set in `scan`. A fixed machine keeps its numbers.
    pub(crate) fn measured(
        &self,
        a: &Admission,
        scan: &mut Scan,
    ) -> fast_gate_diag::Result<Machine> {
        let mut machine = self.machine()?;
        if matches!(self.probe, Probe::Live) {
            machine.busy_threads = self.store.sample_cpu(a, &mut scan.leases)?;
        }
        Ok(machine)
    }

    /// The threads this process may run on; the whole machine on a fixed one.
    fn own_threads(&self, machine: &Machine) -> fast_gate_diag::Result<u32> {
        match &self.probe {
            Probe::Live => machine::own_threads(),
            Probe::Fixed(_) => Ok(machine.threads),
        }
    }

    /// The cgroups above this process, every one; a test's own on a fixed machine.
    fn bounds(&self, slice: Option<&crate::scope::Slice>) -> fast_gate_diag::Result<Vec<PathBuf>> {
        match &self.probe {
            Probe::Live => {
                let own = machine::cgroup::own()?;
                let mut bounds = machine::cgroup::ancestors(&own);
                if let Some(slice) = slice
                    && let Some(parent) = slice.dir().parent()
                {
                    for dir in machine::cgroup::ancestors(parent) {
                        if !bounds.contains(&dir) {
                            bounds.push(dir);
                        }
                    }
                }
                Ok(bounds)
            }
            Probe::Fixed(_) => Ok(self.cgroups.clone()),
        }
    }

    fn choose_slice(&self, run: &RunId) -> fast_gate_diag::Result<Option<crate::scope::Slice>> {
        if self.scopes && crate::scope::available() {
            let own = machine::cgroup::own()?;
            Ok(Some(crate::scope::Slice::for_run_at(run, Some(&own))))
        } else {
            Ok(None)
        }
    }

    /// The lease this process has proved it is running inside, if any.
    pub fn enclosing(&self) -> fast_gate_diag::Result<Option<Lease>> {
        lease::inherited(self)
    }

    /// Takes a lease for `req`, waiting for its turn when `wait` says so. `waiting` is called each
    /// time the run checks and must still wait, with why. A run started inside a lease this process
    /// is part of takes no second share: it gets the one it is part of, with any slots and locks
    /// that lease lacks claimed for it in the queue.
    pub fn admit(
        &self,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<Lease> {
        check_ask(&req.ask)?;
        wait.check(&req.run)?;
        match lease::inherited(self)? {
            Some(outer) => self.within(outer, req, wait, waiting),
            None => self.take(req, None, WaitFor::Run(wait), waiting),
        }
    }

    /// Grant one job an owned share, bound to its frozen invocation.
    pub fn admit_job(
        &self,
        req: Request,
        job: &Job,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<AdmittedJob> {
        self.take_job(req, job, None, waiting)
    }

    pub fn admit_job_observed(
        &self,
        req: Request,
        job: &Job,
        interrupt: &crate::launch::Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<AdmittedJob> {
        self.take_job(req, job, Some(interrupt), waiting)
    }

    fn take_job(
        &self,
        req: Request,
        job: &Job,
        interrupt: Option<&crate::launch::Interrupt>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<AdmittedJob> {
        check_ask(&req.ask)?;
        if &req.run != job.id() {
            return Err(job_admission(job, "the request names a different job"));
        }
        let deadline = job
            .deadline()
            .ok_or_else(|| job_admission(job, "its deadline expired"))?;
        if self.enclosing()?.is_some() {
            return Err(job_admission(job, "it needs a verified child allocation"));
        }
        self.take(
            req,
            None,
            WaitFor::Job {
                job,
                deadline,
                interrupt,
            },
            waiting,
        )
        .map(AdmittedJob)
    }

    /// Waits in the queue for `req`'s own lease.
    fn take(
        &self,
        req: Request,
        parent: Option<model::Registration>,
        waiting_for: WaitFor<'_>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<Lease> {
        let started = Instant::now();
        waiting_for.check(&req.run)?;
        let deadline = waiting_for.mode().deadline();
        let planned = match parent {
            Some(_) => None,
            None => crate::bounded_io::within(deadline, || self.choose_slice(&req.run))?,
        };
        let mut own = crate::bounded_io::within(deadline, || self.ticket(req, planned.as_ref()))?;
        own.parent = parent;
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
        own.registered_tick = Some(model::boot_ms());
        own.deadline_tick = waiting_for.job().map(Job::deadline_tick);
        own.asked_at_ms = now_ms();
        let mut file = Some(self.store.write_ticket(&admission, &own)?);
        drop(admission);
        let mut ticket = Some(own);
        loop {
            // Publish the ticket first, then probe without holding the account lock.
            waiting_for.check(&run)?;
            let disk = crate::bounded_io::within(deadline, || -> fast_gate_diag::Result<_> {
                let outside = self.store.scan()?;
                let own_disk = ticket.as_ref().and_then(|own| own.disk.as_ref());
                let disk = crate::disk::ProbeSet::for_waiter(
                    &disk_reader,
                    own_disk,
                    outside.tickets.iter().filter_map(|peer| peer.disk.as_ref()),
                );
                Ok((disk, !outside.retiring.is_empty()))
            });
            waiting_for.check(&run)?;
            let (disk, retiring) = disk?;
            let a = waiting_for.admission(&self.store, &run)?;
            let step = crate::bounded_io::within(deadline, || {
                self.step(&a, &mut ticket, &mut file, waiting_for, started, &disk)
            });
            drop(a);
            if retiring || matches!(step, Ok(Step::Granted(_))) {
                let store = self.store.clone();
                let _ = std::thread::Builder::new().spawn(move || store.cleanup());
            }
            match step? {
                // The grant goes back at once; what dead runs left is set aside beside it, and a
                // process that exits first leaves the rest to the next sweep.
                Step::Granted(mut lease) => {
                    lease.slice = planned;
                    return Ok(*lease);
                }
                Step::Waits(v, poll) => {
                    waiting(&v);
                    std::thread::sleep(poll);
                }
            }
        }
    }

    /// One look at the queue under the admission lock: the lease when the plan grants it, or the
    /// verdict to wait on, with the ticket written or touched so other waiters plan around it.
    fn step(
        &self,
        a: &Admission,
        ticket: &mut Option<Ticket>,
        file: &mut Option<TicketFile>,
        waiting_for: WaitFor<'_>,
        started: Instant,
        disk: &crate::disk::ProbeSet,
    ) -> fast_gate_diag::Result<Step> {
        let t = ticket
            .as_ref()
            .ok_or_else(|| internal("a ticket was granted twice"))?;
        self.store
            .check_job_wait(a, &t.run, &t.who.worktree, waiting_for.job())?;
        let wait = waiting_for.mode();
        // A limit above the run, read again at every look: one lowered below its ask means it can
        // never start, and one that cannot be read leaves its room unknown, exit 3, never a wait.
        if let Some(why) = above_bound(t)? {
            drop(file.take());
            return Err(Box::new(Diagnostic::error(
                &code::NEVER_FITS,
                format!("run {}: {why}", t.run),
            )));
        }
        let (scan, plan) = replan_after_cache(&self.store, a, t, || self.plan_with(a, t, disk))?;
        if scan.cancels.contains(&t.run) {
            drop(file.take());
            self.store.clear_cancel(&t.run)?;
            return Err(cancelled(&t.run));
        }
        waiting_for.check(&t.run)?;
        match plan.verdict(&t.run).cloned() {
            Some(Verdict::Granted { threads, memory }) => {
                let t = ticket
                    .take()
                    .ok_or_else(|| internal("a ticket was granted twice"))?;
                let t = within::project_claim(t, &scan)?;
                let floors = scan.leases.iter().filter_map(|l| l.lease.kept);
                let floor = floors.map(|k| k.floor).max().unwrap_or(0);
                let lease = self.grant(
                    a,
                    (t, threads, memory),
                    floor,
                    started,
                    file.take(),
                    waiting_for.job(),
                )?;
                Ok(Step::Granted(Box::new(lease)))
            }
            Some(v @ Verdict::Waits { .. }) => {
                let Some(poll) = wait.poll() else {
                    return Err(would_wait(&t.run, &v));
                };
                file.as_ref()
                    .ok_or_else(|| internal("a waiting ticket has no file"))?
                    .touch()?;
                Ok(Step::Waits(v, poll))
            }
            None => Err(internal("the plan left out the run that asked")),
        }
    }

    /// Registers `run` under the admission lock: refuses an ID already in the queue, and clears
    /// marks an earlier run with the ID left, so a retry starts with its own state.
    fn register(&self, _: &Admission, run: &RunId) -> fast_gate_diag::Result<()> {
        if self.store.state(run)?.is_some() {
            return Err(Box::new(Diagnostic::error(
                &code::RUN_IN_QUEUE,
                format!("run {run} already waits or runs"),
            )));
        }
        self.store.clear_stale(run)
    }

    /// The ticket for `req`, checked against the whole budget once: an ask that can never fit
    /// fails now rather than wait forever.
    fn ticket(
        &self,
        req: Request,
        slice: Option<&crate::scope::Slice>,
    ) -> fast_gate_diag::Result<Ticket> {
        let machine = self.machine()?;
        if matches!(self.probe, Probe::Live) {
            self.store.observe_pressure(machine.memory_full10)?;
        }
        let budget = self.limits.budget(&machine)?;
        let (pid, pid_start) = machine::procs::this_process()?;
        let own = self.own_threads(&machine)?;
        let mut ask = req.ask;
        let too_wide = (ask.threads_min > own).then(|| {
            let need = ask.threads_min;
            format!("it needs at least {need} threads, and this process may run on {own}")
        });
        ask.threads_max = ask.threads_max.min(own).max(ask.threads_min);
        let disk = self.disk_policy(&req.worktree)?;
        let ticket = Ticket {
            format: model::FORMAT,
            run: req.run,
            who: Who {
                project: req.project,
                worktree: req.worktree,
                target: req.target,
                class: req.class,
                priority: req.priority,
                pid,
                pid_start,
                boot_id: Some(crate::store::boot_id()?.to_owned()),
            },
            ask,
            cap: req.cap,
            checkout_cap: req.checkout_cap,
            bounds: self.bounds(slice)?,
            disk,
            asked_at_ms: now_ms(),
            seq: 0,
            registered_tick: None,
            deadline_tick: None,
            policy: Some(model::WaitingPolicy {
                kept: budget.kept(),
                edit_lane: self.limits.edit_lane,
                starve_after_ms: budget.starve_after_ms,
            }),
            parent: None,
            needs: (!req.checkout_cap.is_empty())
                .then(|| model::CHECKOUT_CAP.to_owned())
                .into_iter()
                .chain(
                    (req.cap.needs_percentage() || req.checkout_cap.needs_percentage())
                        .then(|| model::SHARE_PERCENT.to_owned()),
                )
                .collect(),
        };
        match never_starts(too_wide, &budget, &machine, &ticket)? {
            Some(why) => Err(Box::new(
                Diagnostic::error(
                    &code::NEVER_FITS,
                    format!("run {} can never start: {why}", ticket.run),
                )
                .note(format!("fast-gate's budget here: {}", budget_line(&budget))),
            )),
            None => Ok(ticket),
        }
    }

    /// The preflight probe used by this request and published in a waiting ticket.
    pub fn disk_policy(
        &self,
        worktree: &std::path::Path,
    ) -> fast_gate_diag::Result<Option<crate::disk::Policy>> {
        let paths = [
            worktree.to_path_buf(),
            self.store.root().to_path_buf(),
            std::env::temp_dir(),
        ]
        .into_iter()
        .chain(self.disk_paths.iter().cloned());
        crate::disk::Policy::new(self.limits.disk_floor, paths)
            .map_err(|error| Diagnostic::error(&code::MACHINE_UNREADABLE, error.to_string()).into())
    }

    /// Reads the queue, sets aside what died, and plans with `own` among the waiters.
    fn plan_with(
        &self,
        a: &Admission,
        own: &Ticket,
        disk: &crate::disk::ProbeSet,
    ) -> fast_gate_diag::Result<(Scan, Plan)> {
        self.store.recover_memory(a)?;
        let mut scan = self.store.scan()?;
        self.store.reclaim(a, &scan.dead)?;
        self.store.schedule_retirement(a, &scan.retiring)?;
        // A stalled waiter, and an entry that cannot be read, are still in the queue: their
        // holds and cancels stay for when they check again.
        let mut present: std::collections::BTreeSet<RunId> = scan
            .tickets
            .iter()
            .chain(&scan.stalled)
            .map(|t| t.run.clone())
            .collect();
        present.extend(scan.leases.iter().map(|l| l.lease.run().clone()));
        present.extend(scan.damaged.iter().filter_map(|d| RunId::new(&d.run).ok()));
        present.insert(own.run.clone());
        self.store.forget_marks(&present)?;
        let mut tickets: Vec<Ticket> = scan
            .tickets
            .iter()
            .filter(|t| t.run != own.run)
            .cloned()
            .collect();
        tickets.push(own.clone());
        let machine = self.measured(a, &mut scan)?;
        if matches!(self.probe, Probe::Live) {
            self.store.observe_pressure(machine.memory_full10)?;
        }
        let served = self.store.served(a)?;
        if let Some(d) = scan.damaged.iter().find(|d| d.blocks_plan()) {
            return Err(Box::new(Diagnostic::error(
                &code::UNREADABLE_ENTRY,
                format!("run {} cannot be read: {}", d.run, d.why),
            )));
        }
        let plan = plan::plan_for(
            &self.limits,
            &machine,
            &scan,
            tickets,
            &served,
            Some(&own.run),
            disk,
        )?;
        Ok((scan, plan))
    }

    /// Grants `ticket` its threads and memory. `floor` is the strictest floor of the live leases,
    /// which the run keeps while it works, with its own.
    fn grant(
        &self,
        admission: &Admission,
        (ticket, threads, memory): (Ticket, u32, u64),
        floor: u64,
        started: Instant,
        file: Option<TicketFile>,
        job: Option<&Job>,
    ) -> fast_gate_diag::Result<Lease> {
        let kept = self.limits.budget(&self.machine()?)?.kept();
        let ticket_kept = ticket.parent.is_none().then_some(kept);
        let record = model::Lease {
            ticket,
            grant: Grant {
                threads,
                memory,
                at_ms: now_ms(),
                order: Some(self.store.next_seq(admission)?),
            },
            kept: ticket_kept,
        };
        let pending = job
            .map(|job| self.store.prepare_job_grant(admission, job, &record))
            .transpose()?;
        let held = if let Some(parent) = &record.ticket.parent {
            let mut launch = self.store.registered_launch(parent)?;
            launch.registered = Some(record.ticket.seq);
            launch.ack = None;
            self.store
                .write_lease_with_launch(admission, &record, &launch)?
        } else {
            self.store.write_lease(admission, &record)?
        };
        if !record.ticket.ask.claims_only() {
            self.store.serve(admission, &record.ticket.who.project)?;
        }
        if let Some((job, pending)) = job.zip(pending.as_ref())
            && let Err(d) = self.store.publish_job_grant(admission, job, pending)
        {
            let _ = held.release();
            return Err(d);
        }
        drop(file);
        let floor = floor.max(kept.floor);
        Ok(Lease::held(self, record, held, started.elapsed(), floor))
    }
}

/// The budget in one line, for messages.
pub fn budget_line(b: &model::Budget) -> String {
    format!(
        "{} threads and {}, of which {} threads and {} are the edit lane",
        b.threads,
        crate::bytes(b.memory),
        b.lane_threads,
        crate::bytes(b.lane_memory)
    )
}

fn would_wait(run: &RunId, v: &Verdict) -> Box<Diagnostic> {
    let (why, place) = match v {
        Verdict::Waits { reason, place } => (crate::view::reason_text(reason), *place),
        Verdict::Granted { .. } => (String::new(), 0),
    };
    Box::new(
        Diagnostic::error(
            &code::WOULD_WAIT,
            format!("run {run} would wait, at place {place} in the queue: {why}"),
        )
        .note(format!("place {place}")),
    )
}

fn job_admission(job: &Job, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("job {} cannot run because {why}", job.id()),
    )
    .into()
}

fn cancelled(run: &RunId) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANCELLED,
        format!("run {run} was cancelled while it waited"),
    ))
}

fn internal(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &fast_gate_diag::codes::cli::INTERNAL,
        why,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask() -> Ask {
        Ask {
            threads_min: 2,
            threads_max: 4,
            memory: 1,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        }
    }

    #[test]
    fn an_ask_that_could_never_start_is_refused_before_it_waits() {
        assert!(check_ask(&ask()).is_ok());
        let mut none = ask();
        none.threads_min = 0;
        let mut upside = ask();
        upside.threads_max = 1;
        let mut nothing = ask();
        nothing.memory = 0;
        let pool = ask().connections("pg", 3, 5).expect("a pool");
        for bad in [none, upside, nothing, pool] {
            let d = check_ask(&bad).expect_err("refused");
            assert_eq!(d.code.id, code::BAD_ASK.id, "{bad:?}");
        }
        let fits = ask().connections("pg", 2, 5).expect("a pool");
        assert!(check_ask(&fits).is_ok(), "4 of 5 at the least threads");
    }
}
