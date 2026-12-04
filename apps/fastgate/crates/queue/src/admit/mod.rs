//! Asking for a share of the machine: take a lease now if the plan grants one, else wait in the
//! queue with a ticket until it does.

mod child;
mod estimate;
mod job;
mod pending;
mod plan;
mod speculative;
mod validate;
mod wait;
mod within;

pub use job::{JobAdmission, QueuedJob};
use plan::above_bound;
pub(crate) use plan::budget;
pub use plan::plan;
pub(crate) use plan::{plan_budget, plan_observed};
pub use speculative::Foreground;
use validate::{check_ask, never_starts};
pub use wait::Wait;
use wait::WaitFor;
pub(crate) use within::uncovered;

use crate::jobs::lifecycle::Job;
use crate::lease::{self, Lease};
use crate::machine::{self, Machine};
use crate::model::{self, Ask, Cap, Class, Limits, Priority, RunId, Ticket, Who, now_ms};
use crate::schedule::{Bound, HoldBy, Plan, Verdict, Waiter};
use crate::store::{Admission, Scan, Store};
use fastgate_diag::{Diagnostic, codes::queue as code};
use std::path::PathBuf;
use std::time::Instant;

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
    /// A duration learned from this workload's completed runs.
    pub expected_ms: Option<u64>,
    pub checkout_cap: Cap,
}

/// An idle tmpfs cache still lowers MemAvailable after its writer's lease disappears.
fn cache_shortfall(verdict: &Verdict) -> u64 {
    match verdict {
        Verdict::Waits {
            reason:
                crate::schedule::Reason::Floor {
                    available,
                    floor,
                    need,
                    ..
                },
            ..
        } => floor.saturating_add(*need).saturating_sub(*available),
        _ => 0,
    }
}

/// Opt in to fixed capacity and fixture-only scheduler bounds for a private test queue.
pub const FIXED_QUEUE_CAPACITY_ENV: &str = "FG_TEST_FIXED_QUEUE_CAPACITY";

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
            let threads = if Self::fixture_has_fixed_capacity() {
                16
            } else {
                std::thread::available_parallelism()
                    .map_or(1, |count| u32::try_from(count.get()).unwrap_or(u32::MAX))
            };
            return Self::Fixed(Machine::fixed(threads, 128 << 30, 128 << 30));
        }
        Self::Live
    }

    fn fixture_has_fixed_capacity() -> bool {
        cfg!(feature = "test-machine")
            && Store::uses_private_fixture()
            && std::env::var_os(FIXED_QUEUE_CAPACITY_ENV).is_some_and(|value| value == "1")
    }

    pub(crate) fn read(&self) -> fastgate_diag::Result<Machine> {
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
    /// own arguments and the command. `None` is this program's own `__launch`, which is fastgate;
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
    parent: Option<child::Parent>,
    application: Application,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Application {
    Explicit,
    Run,
    Compiler,
}

impl Queue {
    pub fn new(store: Store, limits: Limits) -> Self {
        let probe = Probe::configured();
        // Private CLI fixtures normally account for the caller's cgroup limits. A fixture
        // with fixed capacity omits those limits from scheduling and still launches real scopes.
        let cgroups = match probe {
            Probe::Fixed(_) if !Probe::fixture_has_fixed_capacity() => machine::cgroup::own()
                .map(|dir| machine::cgroup::ancestors(&dir))
                .unwrap_or_default(),
            _ => Vec::new(),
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
            parent: None,
            application: Application::Explicit,
        }
    }

    /// The machine's state now.
    pub fn machine(&self) -> fastgate_diag::Result<Machine> {
        self.probe.read()
    }

    /// The machine now, with the CPU it kept busy over the last window, and each lease's own CPU
    /// set in `scan`. A fixed machine keeps its numbers.
    pub(crate) fn measured(
        &self,
        a: &Admission,
        scan: &mut Scan,
    ) -> fastgate_diag::Result<Machine> {
        let mut machine = self.machine()?;
        if matches!(self.probe, Probe::Live) {
            machine.busy_threads = self.store.sample_cpu(a, &mut scan.leases)?;
        }
        Ok(machine)
    }

    /// The threads this process may run on; the whole machine on a fixed one.
    fn own_threads(&self, machine: &Machine) -> fastgate_diag::Result<u32> {
        match &self.probe {
            Probe::Live => machine::own_threads(),
            Probe::Fixed(_) => Ok(machine.threads),
        }
    }

    /// The cgroups above this process, every one; a test's own on a fixed machine.
    fn bounds(&self, slice: Option<&crate::scope::Slice>) -> fastgate_diag::Result<Vec<PathBuf>> {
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

    fn choose_slice(&self, run: &RunId) -> fastgate_diag::Result<Option<crate::scope::Slice>> {
        if self.scopes && crate::scope::available() {
            let own = machine::cgroup::own()?;
            let slice = crate::scope::Slice::for_run_at(run, Some(&own));
            slice
                .validate(run)
                .map_err(|why| Diagnostic::error(&code::COMMAND_NOT_RUN, why))?;
            Ok(Some(slice))
        } else {
            Ok(None)
        }
    }

    /// The lease this process has proved it is running inside, if any.
    pub fn enclosing(&self) -> fastgate_diag::Result<Option<Lease>> {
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
    ) -> fastgate_diag::Result<Lease> {
        self.admit_run(req, wait, None, false, waiting)
    }

    /// Admit a run while a foreground supervisor is listening for cancellation.
    pub fn admit_observed(
        &self,
        req: Request,
        wait: Wait,
        interrupt: &crate::launch::Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        self.admit_run(req, wait, Some(interrupt), false, waiting)
    }

    /// Admit postsubmit on its requested queue lane and preserve pre-launch deadline evidence.
    pub fn admit_postsubmit(
        &self,
        mut req: Request,
        wait: Wait,
        interrupt: &crate::launch::Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        if req.class == Class::Suite {
            // A protected batch stays in the normal suite lane even after a short sample.
            req.expected_ms = None;
        }
        self.admit_run(req, wait, Some(interrupt), true, waiting)
    }

    fn admit_run(
        &self,
        req: Request,
        wait: Wait,
        interrupt: Option<&crate::launch::Interrupt>,
        postsubmit: bool,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        check_ask(&req.ask)?;
        let wait = wait.for_fixture()?;
        let deadline_error = if postsubmit || req.class == Class::Speculative {
            &code::ADMISSION_EXPIRED
        } else {
            &code::COMMAND_NOT_RUN
        };
        let waiting_for = WaitFor::Run(wait, interrupt, deadline_error);
        waiting_for.check(&req.run)?;
        if self.parent.is_none()
            && let Some(outer) = lease::inherited(self)?
        {
            if !outer.record().ticket.explicit_share() && !outer.case_shares_grant() {
                return Err(child::refused(
                    &outer.record().ticket.registration(),
                    "the enclosing grant needs an independently debited child allocation",
                ));
            }
            if outer.case_shares_grant() {
                let registration = outer.record().ticket.registration();
                let _admission = self.store.admission()?;
                let scan = self.store.scan()?;
                self.store.verify_inherited(&scan, &registration)?;
            }
            return self.within(outer, req, wait, waiting);
        }
        if (self.application != Application::Explicit
            || req.class == Class::Speculative
            || postsubmit)
            && self.parent.is_none()
            && self.scopes
            && crate::scope::available()
        {
            // Open the job ledger while idle so applications can admit nested jobs later.
            let mut queue = self.clone();
            queue.store = self
                .store
                .activate_jobs()?
                .outputs_for_outer_run()?
                .store()?;
            return queue.take(req, None, waiting_for, waiting);
        }
        self.take(req, None, waiting_for, waiting)
    }

    /// Registers `run` under the admission lock: refuses an ID already in the queue, and clears
    /// marks an earlier run with the ID left, so a retry starts with its own state.
    fn register(&self, _: &Admission, run: &RunId) -> fastgate_diag::Result<()> {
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
    ) -> fastgate_diag::Result<Ticket> {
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
        let class = if req.class == Class::Suite
            && req.priority == Priority::Normal
            && self.parent.is_none()
            && crate::schedule::short_ask(&budget, &ask, req.expected_ms)
        {
            Class::Edit
        } else {
            req.class
        };
        let disk = self.disk_policy(&req.worktree)?;
        let ticket = Ticket {
            format: model::FORMAT,
            run: req.run,
            who: Who {
                project: req.project,
                worktree: req.worktree,
                target: req.target,
                class,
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
            ledger_root: None,
            output_bindings: Default::default(),
            registered_tick: None,
            deadline_tick: None,
            expected_ms: req.expected_ms,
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
                .note(format!("fastgate's budget here: {}", budget_line(&budget))),
            )),
            None => Ok(ticket),
        }
    }

    /// The preflight probe used by this request and published in a waiting ticket.
    pub fn disk_policy(
        &self,
        worktree: &std::path::Path,
    ) -> fastgate_diag::Result<Option<crate::disk::Policy>> {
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
    ) -> fastgate_diag::Result<(Scan, Plan)> {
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
        tickets.extend(scan.returned_tickets());
        tickets.push(own.clone());
        self.store.sample_child_rooms(&mut scan, &tickets);
        let machine = self.measured(a, &mut scan)?;
        if matches!(self.probe, Probe::Live) {
            self.store.observe_pressure(machine.memory_full10)?;
        }
        let served = self.store.served(a)?;
        scan.require_complete()?;
        if own.who.class != Class::Speculative {
            speculative::exclude_revoked(&self.store, &mut scan);
        }
        let mut plan = plan::plan_for(
            &self.limits,
            &machine,
            &scan,
            tickets,
            &served,
            Some(&own.run),
            disk,
        )?;
        self.hold_pressure_starts(&mut plan, &machine, &scan, Some(own));
        if own.who.class == Class::Speculative && !speculative::idle(&self.store, &scan)? {
            plan.wait_for(&crate::schedule::Reason::SpeculativeBusy, |run| {
                run == &own.run
            });
        }
        Ok((scan, plan))
    }

    pub(crate) fn hold_pressure_starts(
        &self,
        plan: &mut Plan,
        machine: &Machine,
        scan: &Scan,
        own: Option<&Ticket>,
    ) -> Option<crate::schedule::Reason> {
        let budget = self
            .limits
            .budget(machine)
            .ok()?
            .strictest(scan.leases.iter().filter_map(|l| l.lease.kept.as_ref()));
        let reason = self.store.pressure_hold(
            machine.memory_available,
            budget.floor.max(budget.reserve_memory),
        )?;
        plan.wait_for(&reason, |run| {
            !own.into_iter()
                .chain(&scan.tickets)
                .find(|ticket| &ticket.run == run)
                .is_some_and(|t| t.ask.claims_only())
        });
        Some(reason)
    }

    /// Grant the ordinary queue entry. Ready jobs use the staged transaction in pending.rs.
    fn grant(
        &self,
        admission: &Admission,
        record: model::Lease,
        floor: u64,
        started: Instant,
    ) -> fastgate_diag::Result<Lease> {
        let held = if let Some(parent) = record.ticket.supplemental_parent() {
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

fn would_wait(run: &RunId, place: usize, why: &str) -> Box<Diagnostic> {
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
    Box::new(Diagnostic::error(&fastgate_diag::codes::cli::INTERNAL, why))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask() -> Ask {
        Ask {
            threads_min: 2,
            threads_max: 4,
            memory: 1,
            temp: None,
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
