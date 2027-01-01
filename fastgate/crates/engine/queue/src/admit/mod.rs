//! Asking for a share of the machine: take a lease now if the plan grants one, else wait in the
//! queue with a ticket until it does.

mod beside;
#[cfg(all(test, target_os = "linux"))]
mod build_folder;
pub(crate) mod child;
mod estimate;
mod pending;
mod plan;
#[cfg(test)]
mod plan_sequence;
mod validate;
mod wait;
mod within;

use plan::above_bound;
// The queue's snapshot view uses these, and the off-Linux build of this tree has no view yet.
pub use plan::plan;
pub(crate) use plan::{Caller, plan_budget, plan_observed};
pub(crate) use plan::{bounds_above, budget};
use validate::{check_ask, never_starts};
use wait::WaitFor;

use crate::lease::{self, Lease};
use crate::machine;
use crate::store::{Admission, LaunchRecord, Scan, Store};
use fastgate_base::RunId;
use fastgate_base::widths::Widths;
use fastgate_diag::{Diagnostic, codes::queue as code};
#[cfg(test)]
use fastgate_schedule::model::Ask;
use fastgate_schedule::model::Machine;
use fastgate_schedule::model::{self, Limits, Ticket};
use fastgate_schedule::schedule::{Bound, Plan, Verdict, Waiter};
use std::path::PathBuf;
use std::time::Instant;

use crate::probe::{FIXED_QUEUE_CAPACITY_ENV, Named, Probe};
use fastgate_schedule::request::{Request, Wait};

/// Idle tmpfs files stay charged to the host and their enclosing cgroup.
fn cache_shortfall(verdict: &Verdict) -> u64 {
    match verdict {
        Verdict::Waits {
            reason:
                fastgate_schedule::schedule::Reason::Floor {
                    available,
                    floor,
                    need,
                    ..
                },
            ..
        } => floor.saturating_add(*need).saturating_sub(*available),
        Verdict::Waits {
            reason: fastgate_schedule::schedule::Reason::Cgroup { need, room, .. },
            ..
        } => need.saturating_sub(*room),
        _ => 0,
    }
}

impl Probe {
    pub(crate) fn configured() -> Self {
        #[cfg(feature = "test-machine")]
        if std::env::var_os(fastgate_base::env::PRIVATE_QUEUE_ENV)
            .is_some_and(|value| value == "1" || std::path::Path::new(&value).is_absolute())
            && std::env::var_os("FG_TEST_LIVE_MACHINE").is_none()
        {
            let named = Named::read();
            let threads = named.threads.unwrap_or_else(|| {
                if Self::fixture_has_fixed_capacity() {
                    return 16;
                }
                u32::try_from(fastgate_base::threads::own_or_one()).unwrap_or(u32::MAX)
            });
            let memory = named.memory.unwrap_or(128 << 30);
            return Self::Fixed(Machine::fixed(threads, memory, memory));
        }
        Self::Live
    }

    fn fixture_has_fixed_capacity() -> bool {
        cfg!(feature = "test-machine")
            && Store::uses_private_fixture()
            && std::env::var_os(FIXED_QUEUE_CAPACITY_ENV).is_some_and(|value| value == "1")
    }
}

/// Why each resource of an ended run could not be ended, by its own name, for one run that waits.
/// That run need not try the same one again and again.
pub type NotEnded = std::collections::BTreeMap<String, Diagnostic>;

type Reclaim = fn(
    &Store,
    &fastgate_store::Home,
    &Ticket,
    &fastgate_schedule::schedule::Reason,
    &mut NotEnded,
    &dyn Fn() -> fastgate_diag::Result<()>,
) -> fastgate_diag::Result<bool>;

/// The machine queue in one home, with the global config's limits.
#[derive(Debug, Clone)]
pub struct Queue {
    pub store: Store,
    pub limits: Limits,
    machine_limits: Option<Limits>,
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
    /// Whether everything a run starts gives way to the other programs of the machine.
    pub low: bool,
    /// The cgroups above the asking process on a fixed machine, folders of a test's own; a live
    /// machine reads them from `/proc/self/cgroup`.
    pub cgroups: Vec<PathBuf>,
    /// Output locations known to the caller in addition to the queue and the checkout.
    pub disk_paths: Vec<PathBuf>,
    parent: Option<child::Parent>,
    application: Application,
    /// Publish valuable compiler files before reclaiming an idle checkout.
    pub save_build: Option<crate::builds::Stage>,
    /// Optional service owner. Called outside the admission lock, only
    /// when a blocked request could benefit from returning a grant.
    pub reclaim_services: Option<(fastgate_store::Home, Reclaim)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Application {
    Explicit,
    Run,
}

impl Queue {
    /// A queue that admits as `fastgate run` does, outside any other run.
    #[cfg(test)]
    pub(crate) fn of_a_run(store: Store, limits: Limits) -> Self {
        let mut queue = Self::new(store, limits);
        queue.application = Application::Run;
        queue.scopes = false;
        queue.cgroups.clear();
        queue
    }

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
            limits: Named::read().limits(limits),
            machine_limits: None,
            probe,
            launcher: None,
            meminfo: machine::MEMINFO.into(),
            scopes: true,
            low: false,
            cgroups,
            disk_paths: Vec::new(),
            parent: None,
            application: Application::Explicit,
            save_build: None,
            reclaim_services: None,
        }
    }

    /// Apply a command's reserve privately. Other tickets still use their own policy.
    pub fn override_reserve(&mut self, limits: Limits) {
        self.machine_limits.get_or_insert(self.limits);
        let limits = Named::read().limits(limits);
        self.limits.reserve_cpu = limits.reserve_cpu;
        self.limits.reserve_memory = limits.reserve_memory;
        self.limits.memory_floor = limits.memory_floor;
    }

    /// The machine now, with the CPU it kept busy over the last window, and each lease's own CPU
    /// set in `scan`. A fixed machine keeps its numbers. A host with no CPU counters measures no
    /// lease's CPU, so the whole machine's load would count fastgate's own runs as outside work a
    /// second time; there admission plans by the ledger and the reserve alone.
    pub(crate) fn measured(
        &self,
        a: &Admission,
        scan: &mut Scan,
    ) -> fastgate_diag::Result<Machine> {
        self.machine_with(scan, true, |leases, load1, cap, allowed| {
            self.store.sample_cpu(allowed, a, leases, load1, cap)
        })
    }

    /// As [`Queue::measured`], for a run that has waited for a window of its own.
    fn measured_after_window(
        &self,
        a: &Admission,
        scan: &mut Scan,
    ) -> fastgate_diag::Result<Machine> {
        self.machine_with(scan, true, |leases, load1, cap, allowed| {
            self.store.sample_own_window(allowed, a, leases, load1, cap)
        })
    }

    /// As [`Queue::measured`], for a reader that shows the queue: one reading against the stored
    /// ring, never admission's short window, so it holds up no admission.
    pub(crate) fn looked(&self, a: &Admission, scan: &mut Scan) -> fastgate_diag::Result<Machine> {
        self.machine_with(scan, false, |leases, load1, cap, allowed| {
            self.store.look_cpu(allowed, a, leases, load1, cap)
        })
    }

    /// Whether the machine this queue reads keeps the CPU counters that a lease is measured against.
    fn counts_cpu(&self) -> bool {
        #[cfg(test)]
        if crate::store::fake_cpu::is_set() {
            return true;
        }
        matches!(self.probe, Probe::Live) && machine::CPU_COUNTERS
    }

    /// The machine now, with the CPU `sample` measures for `scan`'s leases where the host keeps
    /// counters.
    fn machine_with(
        &self,
        scan: &mut Scan,
        admission: bool,
        sample: impl FnOnce(
            &mut [fastgate_schedule::schedule::Live],
            f64,
            Option<(u32, u32)>,
            &[u32],
        ) -> fastgate_diag::Result<(f64, Option<u64>)>,
    ) -> fastgate_diag::Result<Machine> {
        let mut machine = self.machine_beside(&mut scan.leases)?;
        if self.counts_cpu() {
            let allowed = if admission && matches!(self.probe, Probe::Live) {
                machine::affinity::restrict(&mut machine, scan)
            } else {
                Vec::new()
            };
            let budget = plan::budget(&self.limits, &machine, &scan.leases)?
                .on_cores(machine.allowed.unwrap_or(machine.threads));
            (machine.busy_threads, machine.cpu_window_ms) = sample(
                &mut scan.leases,
                machine.load1,
                Some((budget.threads, budget.reserve_threads)),
                &allowed,
            )?;
        }
        Ok(machine)
    }

    /// The cgroups above this process, every one; a test's own on a fixed machine.
    fn bounds(&self, slice: Option<&crate::scope::Slice>) -> fastgate_diag::Result<Vec<PathBuf>> {
        match &self.probe {
            Probe::Live => {
                let own = machine::cgroup::own_in_tree()?;
                let mut bounds = own.map_or_else(Vec::new, |own| machine::cgroup::ancestors(&own));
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
            let slice = crate::scope::slice_for(run, &own)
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
    /// is part of takes no second share: it gets the one it is part of, with any slots that
    /// lease lacks claimed for it in the queue.
    pub fn admit(
        &self,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        self.admit_run(req, wait, None, waiting)
    }

    /// Admit a run while a foreground supervisor is listening for cancellation.
    pub fn admit_observed(
        &self,
        req: Request,
        wait: Wait,
        interrupt: &crate::launch::Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        self.admit_run(req, wait, Some(interrupt), waiting)
    }

    fn admit_run(
        &self,
        req: Request,
        wait: Wait,
        interrupt: Option<&crate::launch::Interrupt>,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        check_ask(&req.ask)?;
        if let Some(parent) = &self.parent
            && !req.ask.shared_memory.is_empty()
        {
            return Err(child::refused(
                &parent.registration,
                "shared services require a root grant",
            ));
        }
        let wait = wait::for_fixture(wait)?;
        let waiting_for = WaitFor(wait, interrupt);
        // Other runs start their programs meanwhile, so what was read before the wait is old.
        let waiting = &mut |verdict: &Verdict| {
            fastgate_base::started::count();
            waiting(verdict);
        };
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
        self.take(req, None, waiting_for, waiting)
    }

    /// Registers `run` under the admission lock: refuses an ID already in the queue, and clears
    /// the previous cancellation mark for the same ID, so a retry starts with its own state.
    fn register(&self, _: &Admission, run: &RunId) -> fastgate_diag::Result<()> {
        if self.store.state(run)?.is_some() {
            return Err(Box::new(Diagnostic::error(
                &code::RUN_IN_QUEUE,
                format!("run {run} already waits or runs"),
            )));
        }
        self.store.clear_cancel(run)
    }

    /// The ticket for `req`, checked against the whole budget once: an ask that can never fit
    /// fails now rather than wait forever.
    fn ticket(
        &self,
        mut req: Request,
        slice: Option<&crate::scope::Slice>,
    ) -> fastgate_diag::Result<Ticket> {
        let machine = self.machine()?;
        if matches!(self.probe, Probe::Live) {
            self.store.observe_pressure(machine.memory_full10)?;
        }
        let budget = self.limits.budget(&machine)?;
        let (pid, pid_start) = machine::procs::this_process()?;
        let own = self.probe.own_threads(&machine)?;
        let too_wide = (req.ask.threads_min > own).then(|| {
            let need = req.ask.threads_min;
            format!("it needs at least {need} threads, and this process may run on {own}")
        });
        req.ask.threads_max = req.ask.threads_max.min(own).max(req.ask.threads_min);
        // Without a slice the runner cannot raise its memory for later work.
        if slice.is_none()
            && let Some(growth) = &mut req.ask.grow
        {
            growth.first_threads = None;
        }
        let disk = self.disk_policy(&req.worktree)?;
        let boot_id = Some(crate::store::boot_id()?.to_owned());
        let bounds = self.bounds(slice)?;
        let mut ticket = crate::ticket::from_request(req, (pid, pid_start), boot_id, disk, &budget);
        ticket.who.home = self.store.home().map(str::to_owned);
        ticket.policy.shared = self
            .machine_limits
            .map(|base| base.shared_reserve(&machine, budget.kept()));
        ticket.bounds = bounds;
        ticket.needs = (!ticket.checkout_cap.is_empty())
            .then(|| model::CHECKOUT_CAP.to_owned())
            .into_iter()
            .chain(
                (ticket.cap.needs_percentage() || ticket.checkout_cap.needs_percentage())
                    .then(|| model::SHARE_PERCENT.to_owned()),
            )
            .collect();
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
    ) -> fastgate_diag::Result<Option<fastgate_schedule::model::DiskPolicy>> {
        let paths = [
            worktree.to_path_buf(),
            self.store.root().to_path_buf(),
            std::env::temp_dir(),
        ]
        .into_iter()
        .chain(std::env::var_os(fastgate_base::env::TMPFS_DIR_ENV).map(PathBuf::from))
        .chain(self.disk_paths.iter().cloned());
        crate::disk::policy(self.disk_floor(), paths)
            .map_err(|error| Diagnostic::error(&code::MACHINE_UNREADABLE, error.to_string()).into())
    }

    /// The space that a disk keeps free.
    fn disk_floor(&self) -> fastgate_base::amount::Amount {
        let floor = self.limits.disk_floor;
        #[cfg(feature = "test-queue")]
        let floor = crate::store::private_disk_floor(floor);
        floor
    }

    /// Whether the disk of `path` still keeps its free space once `bytes` more are written there, or
    /// `None` when the disk cannot be read. A folder in RAM takes nothing of a disk.
    pub fn disk_takes(&self, path: &std::path::Path, bytes: u64) -> Option<bool> {
        let space = crate::disk::Space::read(path, self.disk_floor()).ok()?;
        Some(space.is_none_or(|space| space.available >= space.floor.saturating_add(bytes)))
    }

    /// Reads the queue, sets aside what died, and plans with `own` among the waiters, which
    /// still waits as long as `patience` says for a better width, and may have `measured` a window of
    /// its own. Gives the machine it planned on too, so a grant records the reserve of the reading that
    /// admitted it.
    fn plan_with(
        &self,
        a: &Admission,
        own: &Ticket,
        (patience, measured, allow_idle): (fastgate_schedule::schedule::Patience, bool, bool),
        disk: &crate::disk::ProbeSet,
    ) -> fastgate_diag::Result<(Scan, Plan, Machine, u64)> {
        self.store.recover_memory(a)?;
        let mut scan = self.store.scan()?;
        self.store.reclaim(a, &scan.dead)?;
        self.store.schedule_retirement(a, &scan.retiring)?;
        // A claim that cannot be written leaves the lease charged, as it was before the look.
        let _ = self.store.claim_orphans(a, &scan.unattended);
        // Keep cancels for stalled waiters and unreadable entries until they check again.
        let mut present: std::collections::BTreeSet<RunId> = scan
            .tickets
            .iter()
            .chain(&scan.stalled)
            .map(|t| t.run.clone())
            .collect();
        present.extend(scan.leases.iter().map(|l| l.lease.run().clone()));
        present.extend(scan.damaged.iter().filter_map(|d| RunId::new(&d.run).ok()));
        present.insert(own.run.clone());
        self.store.forget_cancels(&present)?;
        // A child takes threads from its parent. A supplemental claim such as
        // retaining the output folders takes none. Neither needs a CPU sample.
        let machine = match &own.parent {
            Some(_) => self.machine_beside(&mut scan.leases)?,
            None if measured => self.measured_after_window(a, &mut scan)?,
            None => self.measured(a, &mut scan)?,
        };
        if matches!(self.probe, Probe::Live) {
            self.store.observe_pressure(machine.memory_full10)?;
        }
        let tickets = waiting_with(own, &scan);
        self.store.sample_child_rooms(&mut scan, &tickets);
        scan.require_complete()?;
        #[cfg(test)]
        let recorded = tickets.clone();
        let caller = plan::Caller {
            run: &own.run,
            patience,
        };
        let budget = plan::budget(&self.limits, &machine, &scan.leases)?;
        let sizing = plan::for_growth(&machine, &budget, || {
            if allow_idle && own.parent.is_none() {
                crate::builds::idle_bytes(&self.store)
            } else {
                0
            }
        });
        let plan = plan::plan_budget(&budget, &sizing, &scan, tickets, Some(caller), disk)?;
        // The normal growth formula sees idle files as free. The live floor never does.
        // Recheck after returning the missing bytes before issuing any such offer.
        let credit = sizing
            .memory_available
            .saturating_sub(machine.memory_available);
        let short = credit.saturating_sub(plan.above_floor);
        #[cfg(test)]
        plan_sequence::record(&self.limits, &sizing, &scan, &recorded, &plan);
        Ok((scan, plan, machine, short))
    }

    /// Grant the queue entry and register it with its parent when it borrows an allocation. `widths`
    /// is what the record of the run begins with.
    fn grant(
        &self,
        admission: &Admission,
        record: model::Lease,
        floor: u64,
        (started, widths): (Instant, Widths),
    ) -> fastgate_diag::Result<Lease> {
        let mut launch = match record.ticket.supplemental_parent() {
            Some(parent) => LaunchRecord::for_supplemental_claim(
                self.store.registered_launch(parent)?,
                record.ticket.seq,
            ),
            None => LaunchRecord::for_ticket(&record.ticket),
        };
        launch.widths = widths;
        let held = self
            .store
            .write_lease_with_launch(admission, &record, &launch)?;
        Ok(Lease::held(self, record, held, started.elapsed(), floor))
    }
}

/// The runs that `own` is planned among, itself the last of them.
fn waiting_with(own: &Ticket, scan: &Scan) -> Vec<Ticket> {
    let mut tickets: Vec<Ticket> = scan
        .tickets
        .iter()
        // A pending waiter can require exactly the bytes released
        // by cleanup. Only existing grants compete with that helper.
        .filter(|t| !own.service_release() && t.run != own.run && !scan.cancels.contains(&t.run))
        .cloned()
        .collect();
    tickets.extend(scan.returned_tickets());
    tickets.push(own.clone());
    tickets
}

/// The budget in one line, for messages.
pub fn budget_line(b: &model::Budget) -> String {
    format!(
        "{} threads and {}",
        b.threads,
        fastgate_base::format::bytes(b.memory)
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
    use fastgate_schedule::Slot;

    fn ask() -> Ask {
        Ask {
            threads_min: 2,
            ..Ask::resources(4, 1)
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
        let copies = |count| {
            let mut ask = ask();
            let capacity = 5;
            ask.slots.insert("copies".into(), Slot { count, capacity });
            ask
        };
        let pool = copies(6);
        for bad in [none, upside, nothing, pool] {
            let d = check_ask(&bad).expect_err("refused");
            assert_eq!(d.code.id, code::BAD_ASK.id, "{bad:?}");
        }
        assert!(check_ask(&copies(5)).is_ok(), "all five");
    }
}
