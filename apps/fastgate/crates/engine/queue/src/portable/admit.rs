//! Portable admission uses the shared scheduler and the declared grant ledger.

use crate::launch::Interrupt;
use crate::lease::Lease;
use crate::store::{self, Active, Phase, Scan, Store};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::Machine;
use fastgate_schedule::model::{self, Grant, Limits, Ticket};
use fastgate_schedule::schedule::{self, Plan, Reason, Verdict, Waiter};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::probe::{FIXED_QUEUE_CAPACITY_ENV, Probe};
use fastgate_schedule::request::{Request, Wait};

/// How long a worker waits for its supervisor to publish the worker's own identity.
const WORKER_PROOF: Duration = Duration::from_secs(10);
impl Probe {
    pub(crate) fn configured() -> Self {
        if cfg!(feature = "test-machine")
            && Store::uses_private_fixture()
            && std::env::var_os(FIXED_QUEUE_CAPACITY_ENV).is_some()
        {
            Self::Fixed(Machine::fixed(16, 128 << 30, 128 << 30))
        } else {
            Self::Live
        }
    }
}

#[derive(Debug, Clone)]
pub struct Queue {
    pub store: Store,
    pub limits: Limits,
    pub probe: Probe,
    pub disk_paths: Vec<PathBuf>,
}

impl Queue {
    pub fn new(store: Store, limits: Limits) -> Self {
        Self {
            store,
            limits,
            probe: Probe::configured(),
            disk_paths: Vec::new(),
        }
    }

    pub fn own_threads(&self, machine: &Machine) -> Result<u32> {
        self.probe.own_threads(machine)
    }

    pub fn stable_capacity(&self, req: &Request) -> Result<(u32, u64)> {
        let machine = self.machine()?;
        let (threads, memory) = req.stable_budget(&self.limits, &machine)?;
        Ok((threads.min(self.own_threads(&machine)?), memory))
    }

    pub fn fit_default_memory(&self, req: &mut Request) -> Result<Option<Diagnostic>> {
        let (_, ceiling) = self.stable_capacity(req)?;
        if ceiling == 0 {
            return Err(Diagnostic::error(
                &code::NEVER_FITS,
                "the queue leaves no memory for this command",
            )
            .into());
        }
        if req.ask.memory <= ceiling {
            return Ok(None);
        }
        let original = req.ask.memory;
        req.ask.memory = ceiling;
        Ok(Some(Diagnostic::warning(
            &code::ESTIMATE_ABOVE,
            format!(
                "the default memory cap {} was reduced to {} by the queue budget",
                fastgate_base::format::bytes(original),
                fastgate_base::format::bytes(ceiling)
            ),
        )))
    }

    pub fn disk_policy(&self, cwd: &Path) -> Result<Option<fastgate_schedule::model::DiskPolicy>> {
        crate::disk::policy(
            self.limits.disk_floor,
            [
                cwd.to_path_buf(),
                self.store.root().to_path_buf(),
                std::env::temp_dir(),
            ]
            .into_iter()
            .chain(self.disk_paths.iter().cloned()),
        )
        .map_err(|error| store::io(cwd, "checked for disk space", &error))
    }

    pub fn admit(
        &self,
        request: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> Result<Lease> {
        self.admit_observed(request, wait, &Interrupt::manual(), waiting)
    }

    pub fn admit_observed(
        &self,
        request: Request,
        wait: Wait,
        interrupt: &Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> Result<Lease> {
        fastgate_schedule::request::check_ask(&request.ask)?;
        let started = Instant::now();
        let machine = self.machine()?;
        let (ticket, owner) = self.register(request, &machine)?;
        let result = self.await_grant(&ticket, wait, interrupt, waiting);
        match result {
            Ok(grant) => Ok(Lease::owned(
                self.store.clone(),
                grant,
                owner,
                started.elapsed(),
            )),
            Err(failure) => {
                if let Ok(_locked) = self.store.admission() {
                    let _ = store::remove(&self.store.ticket_path(&ticket.run));
                }
                Err(failure)
            }
        }
    }

    fn register(
        &self,
        req: Request,
        machine: &Machine,
    ) -> Result<(Ticket, fastgate_base::fs::flock::FileLock)> {
        let (threads, max) = self.stable_capacity(&req)?;
        if req.ask.threads_min > threads || req.ask.memory > max {
            return Err(Diagnostic::error(
                &code::NEVER_FITS,
                format!("run {} exceeds the machine or project limits", req.run),
            )
            .into());
        }
        let disk = self.disk_policy(&req.worktree)?;
        let budget = self.limits.budget(machine)?;
        let ident = crate::launch::identity(std::process::id()).map_err(|error| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("the queue caller's identity could not be read: {error}"),
            )
        })?;
        let _locked = self.store.admission()?;
        let owner = self.store.owner(&req.run)?;
        if let Some(row) = self.store.active(&req.run)? {
            if matches!(row.phase, Phase::Launching | Phase::Running(_)) {
                return Err(Diagnostic::error(
                    &code::ALREADY_RUNNING,
                    format!("run {} has a tree whose retirement is unknown", req.run),
                )
                .into());
            }
            self.store.archive(&row)?;
        }
        store::remove(&self.store.record_path("retired", &req.run))?;
        store::remove(&self.store.record_path("cancel", &req.run))?;
        let mut ticket =
            crate::ticket::from_request(req, (ident.pid, ident.birth), None, disk, &budget);
        ticket.seq = self.store.next_seq()?;
        store::write(&self.store.ticket_path(&ticket.run), &ticket)?;
        Ok((ticket, owner))
    }

    fn await_grant(
        &self,
        ticket: &Ticket,
        wait: Wait,
        interrupt: &Interrupt,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> Result<model::Lease> {
        loop {
            if interrupt.requested() {
                return Err(cancelled(&ticket.run));
            }
            if wait.deadline().is_some_and(|end| Instant::now() >= end) {
                return Err(Diagnostic::error(
                    &code::ADMISSION_EXPIRED,
                    format!("run {}: the queue deadline expired", ticket.run),
                )
                .into());
            }
            let machine = self.machine()?;
            let lock_end = Instant::now() + Duration::from_secs(10);
            let (verdict, granted) = {
                let _locked = self
                    .store
                    .admission_until(wait.deadline().map_or(lock_end, |end| end.min(lock_end)))?;
                if self.store.cancelled(&ticket.registration())? {
                    return Err(cancelled(&ticket.run));
                }
                let scan = self.store.scan(true)?;
                let plan = self.plan(&machine, &scan)?;
                let verdict = plan.verdict(&ticket.run).cloned().ok_or_else(|| {
                    Diagnostic::error(
                        &code::UNREADABLE_ENTRY,
                        format!("run {} is missing from the admission plan", ticket.run),
                    )
                })?;
                let granted = if let Verdict::Granted { threads, memory } = verdict {
                    let lease = model::Lease {
                        ticket: ticket.clone(),
                        grant: Grant {
                            threads,
                            memory,
                            at_ms: now_ms(),
                            order: Some(self.store.next_seq()?),
                        },
                        kept: ticket.policy.map(|p| p.kept),
                    };
                    store::write(
                        &self.store.lease_path(&ticket.run),
                        &Active {
                            lease: lease.clone(),
                            phase: Phase::Granted,
                        },
                    )?;
                    store::remove(&self.store.ticket_path(&ticket.run))?;
                    Some(lease)
                } else {
                    None
                };
                (verdict, granted)
            };
            waiting(&verdict);
            if let Some(lease) = granted {
                return Ok(lease);
            }
            if let Verdict::Waits {
                reason:
                    Reason::DiskFloor { .. }
                    | Reason::DiskImpossible { .. }
                    | Reason::DiskUnknown { .. },
                ..
            } = &verdict
            {
                return Err(Diagnostic::error(&code::WOULD_WAIT, wait_text(&verdict)).into());
            }
            match wait.poll() {
                Some(duration) => std::thread::sleep(duration),
                None => {
                    return Err(Diagnostic::error(
                        &code::WOULD_WAIT,
                        format!("run {}: {}", ticket.run, wait_text(&verdict)),
                    )
                    .into());
                }
            }
        }
    }

    pub(crate) fn plan(&self, machine: &Machine, scan: &Scan) -> Result<Plan> {
        let budget = self.limits.budget(machine)?;
        let mut waiting = Vec::new();
        let mut blocked = Vec::new();
        let damage = scan.damaged.first();
        for ticket in &scan.tickets {
            let cannot_start = if let Some(entry) = damage {
                Some(Reason::Unprobed {
                    why: format!("queue record {}: {}", entry.run, entry.why),
                })
            } else {
                ticket.disk.as_ref().and_then(crate::disk::blocked)
            };
            if let Some(reason) = cannot_start {
                blocked.push((ticket.run.clone(), Verdict::Waits { reason, place: 0 }));
            } else {
                waiting.push(Waiter {
                    ticket: ticket.clone(),
                    bounds: Vec::new(),
                });
            }
        }
        let now = schedule::Now {
            ms: now_ms(),
            boot_ms: crate::clock::boot_ms(),
        };
        let mut plan = schedule::plan(&budget, machine, &scan.leases, &waiting, now);
        plan.entries.extend(blocked);
        Ok(plan)
    }

    /// The lease a worker runs inside: the run its supervisor named in the lease variable, once
    /// this process proves it is that run's supervised root. `None` for a process that is not a
    /// worker, or a worker with no lease variable, because a portable run that is not a worker
    /// always takes a lease of its own.
    pub fn enclosing_for_run(&mut self, worker: bool) -> Result<Option<Lease>> {
        if !worker {
            return Ok(None);
        }
        self.worker_lease(std::env::var(fastgate_base::env::LEASE_ENV).ok())
    }

    fn worker_lease(&self, named: Option<String>) -> Result<Option<Lease>> {
        let Some(key) = named else {
            return Ok(None);
        };
        let run = RunId::new(&key)?;
        self.verify_worker(&run, Instant::now() + WORKER_PROOF)
            .map(Some)
    }

    /// The worker only borrows after its own OS identity matches the exact supervised root.
    fn verify_worker(&self, run: &RunId, deadline: Instant) -> Result<Lease> {
        let ident = crate::launch::identity(std::process::id()).map_err(|error| {
            Diagnostic::error(
                &code::COMMAND_NOT_RUN,
                format!("the worker identity could not be read: {error}"),
            )
        })?;
        loop {
            {
                let _locked = self.store.admission_until(deadline)?;
                let Some(record) = self.store.active(run)? else {
                    return Err(unverified(run));
                };
                if !self.store.owner_alive(run)?
                    || self.store.cancelled(&record.lease.ticket.registration())?
                {
                    return Err(unverified(run));
                }
                match record.phase {
                    Phase::Running(worker)
                        if worker.pid == ident.pid
                            && worker.birth == ident.birth
                            && fastgate_exec::supervisor::verify_member(
                                &worker.membership,
                                ident,
                            )
                            .unwrap_or(false) =>
                    {
                        return Ok(Lease::borrowed(self.store.clone(), record.lease));
                    }
                    Phase::Launching => {}
                    _ => return Err(unverified(run)),
                }
            }
            if Instant::now() >= deadline {
                return Err(unverified(run));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

pub(crate) fn cancelled(run: &RunId) -> Box<Diagnostic> {
    Diagnostic::error(&code::CANCELLED, format!("run {run} was cancelled")).into()
}

fn unverified(run: &RunId) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("worker does not own the supervised identity for run {run}"),
    )
    .into()
}

fn wait_text(verdict: &Verdict) -> String {
    match verdict {
        Verdict::Waits { reason, .. } => fastgate_schedule::reason::reason_text(reason),
        Verdict::Granted { .. } => "its grant was not written".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TreeState;
    use fastgate_base::amount::Amount;

    #[test]
    fn an_unverified_launch_keeps_its_grant_after_its_owner_unlocks() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::at(&fixture.path().join("queue")).unwrap();
        let mut limits = Limits::test_defaults();
        limits.reserve_cpu = Amount::Count(0);
        limits.disk_floor = Amount::Count(0);
        let mut queue = Queue::new(store.clone(), limits);
        queue.probe = Probe::Fixed(Machine::fixed(2, 64 << 30, 64 << 30));
        let request = |run: &str| {
            crate::ticket::fixture(
                RunId::new(run).unwrap(),
                fixture.path(),
                "fixture",
                run,
                2,
                1 << 30,
            )
        };
        let lease = queue
            .admit(request("started"), Wait::No, &mut |_| {})
            .unwrap();
        let registration = lease.registration();
        assert!(
            store.active(lease.run()).unwrap().is_some(),
            "the owner lock does not lock the record"
        );
        store
            .change(&registration, &Phase::Granted, Phase::Launching)
            .unwrap();
        lease.release().unwrap();

        assert_eq!(store.tree(&registration.run).unwrap(), TreeState::Unknown);
        let blocked = queue
            .admit(request("second"), Wait::No, &mut |_| {})
            .unwrap_err();
        assert_eq!(blocked.code.id, code::WOULD_WAIT.id);

        // Model the exact proof that the executable supervisor would have recorded.
        store
            .change(&registration, &Phase::Launching, Phase::Retired)
            .unwrap();
        let after = queue
            .admit(request("second"), Wait::No, &mut |_| {})
            .unwrap();
        assert_eq!(after.threads(), 2);
    }

    #[test]
    fn only_a_worker_named_by_a_live_supervised_run_borrows_its_lease() {
        let fixture = tempfile::tempdir().unwrap();
        let store = Store::at(&fixture.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());

        assert!(queue.enclosing_for_run(false).unwrap().is_none());
        assert!(queue.worker_lease(None).unwrap().is_none());
        let invalid = queue.worker_lease(Some("not a run id".into())).unwrap_err();
        assert_eq!(invalid.cause, RunId::new("not a run id").unwrap_err().cause);
        let unknown = queue.worker_lease(Some("absent".into())).unwrap_err();
        assert_eq!(
            unknown.cause,
            unverified(&RunId::new("absent").unwrap()).cause
        );
    }

    #[test]
    fn a_portable_queue_never_calls_a_project_idle() {
        let fixture = tempfile::tempdir().unwrap();
        assert!(!Store::project_idle(fixture.path(), "fixture"));
    }
}
