//! Asking for a share of the machine: take a lease now if the plan grants one, else wait in the
//! queue with a ticket until it does.

use crate::lease::{self, Lease};
use crate::machine::{self, Machine};
use crate::model::{self, Ask, Cap, Class, Grant, Limits, Priority, RunId, Ticket, Who, now_ms};
use crate::schedule::{self, HoldBy, Plan, Verdict, Waiter};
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
}

/// Whether a run that does not fit now waits for its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Wait, checking again every `poll`.
    Yes { poll: Duration },
    /// Exit 3 with the run's place, for an agent that would rather do other work first.
    No,
}

impl Wait {
    /// How often a waiting run checks the queue again. A freed lease is seen within this.
    pub const POLL: Duration = Duration::from_millis(100);

    pub fn yes() -> Self {
        Self::Yes { poll: Self::POLL }
    }
}

/// Where the queue reads the machine's state.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    /// `/proc` and the cgroup files, read at each check.
    Live,
    /// These numbers, for tests that must not depend on the load of the machine they run on.
    Fixed(Machine),
}

/// The machine queue in one home, with the global config's limits.
#[derive(Debug, Clone)]
pub struct Queue {
    pub store: Store,
    pub limits: Limits,
    pub probe: Probe,
}

impl Queue {
    pub fn new(store: Store, limits: Limits) -> Self {
        Self {
            store,
            limits,
            probe: Probe::Live,
        }
    }

    /// The machine's state now.
    pub fn machine(&self) -> fast_gate_diag::Result<Machine> {
        match &self.probe {
            Probe::Live => machine::probe(),
            Probe::Fixed(m) => Ok(m.clone()),
        }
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

    /// The memory this process's cgroups leave room for; none on a fixed machine.
    fn cgroup_room(&self) -> fast_gate_diag::Result<Option<u64>> {
        match &self.probe {
            Probe::Live => machine::cgroup_room(),
            Probe::Fixed(_) => Ok(None),
        }
    }

    /// Takes a lease for `req`, waiting for its turn when `wait` says so. `waiting` is called each
    /// time the run checks and must still wait, with why. A run started under a lease this process
    /// already holds takes no second share: it gets the one it is part of.
    pub fn admit(
        &self,
        req: Request,
        wait: Wait,
        waiting: &mut dyn FnMut(&Verdict),
    ) -> fast_gate_diag::Result<Lease> {
        if let Some(inherited) = lease::inherited(&self.store)? {
            return Ok(inherited);
        }
        let started = Instant::now();
        let ticket = self.ticket(req)?;
        let mut file: Option<TicketFile> = None;
        loop {
            let admission = self.store.admission()?;
            let (scan, plan) = self.plan_with(&admission, &ticket)?;
            if scan.cancels.contains(&ticket.run) {
                drop(file.take());
                self.store.clear_cancel(&ticket.run)?;
                return Err(cancelled(&ticket.run));
            }
            match plan.verdict(&ticket.run).cloned() {
                Some(Verdict::Granted { threads, memory }) => {
                    return self.grant(&admission, ticket, threads, memory, started, file);
                }
                Some(v @ Verdict::Waits { .. }) => match wait {
                    Wait::No => return Err(would_wait(&ticket.run, &v)),
                    Wait::Yes { poll } => {
                        if file.is_none() {
                            file = Some(self.store.write_ticket(&admission, &ticket)?);
                        }
                        drop(admission);
                        waiting(&v);
                        std::thread::sleep(poll);
                    }
                },
                None => return Err(internal("the plan left out the run that asked")),
            }
        }
    }

    /// The ticket for `req`, checked against the whole budget once: an ask that can never fit
    /// fails now rather than wait forever.
    fn ticket(&self, req: Request) -> fast_gate_diag::Result<Ticket> {
        if self.store.state(&req.run)?.is_some() {
            return Err(Box::new(Diagnostic::error(
                &code::RUN_IN_QUEUE,
                format!("run {} already waits or runs", req.run),
            )));
        }
        let machine = self.machine()?;
        let budget = self.limits.budget(&machine)?;
        let (pid, pid_start) = machine::procs::this_process();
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
            },
            ask: req.ask,
            cap: req.cap,
            cgroup_room: self.cgroup_room()?,
            asked_at_ms: now_ms(),
        };
        match schedule::never_fits(&budget, &machine, &ticket) {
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

    /// Reads the queue, sets aside what died, and plans with `own` among the waiters.
    fn plan_with(&self, a: &Admission, own: &Ticket) -> fast_gate_diag::Result<(Scan, Plan)> {
        let mut scan = self.store.scan()?;
        self.store.reclaim(a, &scan.dead)?;
        let mut present: std::collections::BTreeSet<RunId> =
            scan.tickets.iter().map(|t| t.run.clone()).collect();
        present.extend(scan.leases.iter().map(|l| l.lease.run().clone()));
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
        let plan = plan(&self.limits, &machine, &scan, tickets)?;
        Ok((scan, plan))
    }

    fn grant(
        &self,
        admission: &Admission,
        ticket: Ticket,
        threads: u32,
        memory: u64,
        started: Instant,
        file: Option<TicketFile>,
    ) -> fast_gate_diag::Result<Lease> {
        let record = model::Lease {
            ticket,
            grant: Grant {
                threads,
                memory,
                at_ms: now_ms(),
            },
            cgroup: None,
        };
        let held = self.store.write_lease(admission, &record)?;
        drop(file);
        Ok(Lease::held(
            self.store.clone(),
            record,
            held,
            started.elapsed(),
        ))
    }
}

/// The plan for the queue as `scan` read it, with `tickets` waiting and the holds applied.
pub fn plan(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
) -> fast_gate_diag::Result<Plan> {
    let budget = limits.budget(machine)?;
    let waiters: Vec<Waiter> = tickets
        .into_iter()
        .map(|ticket| {
            let held = if scan.holds.runs.contains(&ticket.run) {
                Some(HoldBy::Run)
            } else if scan.holds.projects.contains(&ticket.who.project) {
                Some(HoldBy::Project)
            } else {
                None
            };
            Waiter { ticket, held }
        })
        .collect();
    Ok(schedule::plan(
        &budget,
        machine,
        &scan.leases,
        &waiters,
        now_ms(),
    ))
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
