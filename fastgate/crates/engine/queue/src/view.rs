//! What `fastgate queue` shows: what runs, what waits and why, read without changing anything.

use crate::admit::Queue;
use crate::admit::plan_observed;
use crate::machine::procs;
use crate::store::{CpuWindow, Damaged, Liveness, liveness};
use fastgate_base::RunId;
use fastgate_base::allowance::{MemoryUse, Spent, ThreadUse};
use fastgate_base::progress::{Step, Target};
use fastgate_base::starter::Starter;
use fastgate_base::time::now_ms;
use fastgate_schedule::model::Machine;
use fastgate_schedule::model::{Budget, Class, Priority, Ticket};
use fastgate_schedule::reason::reason_text;
use fastgate_schedule::schedule::{Live, Plan, Reason, Verdict};
use serde::Serialize;
use std::path::PathBuf;

mod allowance;
mod holds;

pub use allowance::{Allowed, of_all};
use allowance::{Look, Told};

/// The whole queue now.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub containment: Containment,
    pub machine: Machine,
    /// Actual machine activity. Without a counter interval the planner's number
    /// estimates work outside the queue, not total CPU use.
    #[serde(skip)]
    pub measured_busy: Option<f64>,
    pub budget: Budget,
    /// The threads and the memory of all runs together.
    pub thread_use: ThreadUse,
    pub memory_use: MemoryUse,
    pub running: Vec<Running>,
    pub waiting: Vec<Waiting>,
    /// Live entries that cannot be read. A damaged lease holds every waiting run.
    pub damaged: Vec<Damaged>,
    #[serde(skip)]
    missing_pressure: Option<String>,
}

/// The backend a new run would use on this host, as `fastgate queue` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Containment {
    Systemd,
    ProcessGroup,
    JobObject,
    Session,
}

impl Containment {
    /// The name of the backend of `kind`.
    pub const fn of(kind: fastgate_exec::capabilities::Kind) -> Self {
        use fastgate_exec::capabilities::Kind;
        match kind {
            Kind::Systemd => Self::Systemd,
            Kind::Group => Self::ProcessGroup,
            Kind::Job => Self::JobObject,
            Kind::Darwin => Self::Session,
        }
    }

    /// The backend a new run would use.
    fn selected(scopes: bool) -> Self {
        Self::of(crate::machine::units::selected(scopes))
    }
}

/// A run that holds a lease.
#[derive(Debug, Clone, Serialize)]
pub struct Running {
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    /// Who started the command it belongs to.
    pub started_by: Starter,
    /// The version of fastgate it runs with. A run of an older fastgate does not say it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastgate: Option<String>,
    pub threads: u32,
    /// The most it asked for. The machine budget can limit it further.
    pub threads_max: u32,
    /// The original numbers behind the explanation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<fastgate_schedule::model::Start>,
    /// What set the initial width, before this run or its neighbours changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_reason: Option<String>,
    pub memory: u64,
    /// What its cgroup measures now, when it names one.
    pub memory_now: Option<u64>,
    /// The CPU it kept busy over the last sampling window, in threads, when its cgroup measures it.
    pub cpu_threads: Option<f64>,
    #[serde(skip_serializing_if = "fastgate_base::allowance::ThreadSharing::is_empty")]
    pub thread_sharing: fastgate_base::allowance::ThreadSharing,
    /// How many threads it may use and does use, and why not more.
    pub thread_use: ThreadUse,
    pub memory_use: MemoryUse,
    /// What `thread_use.used` is worked out from, to add it up over the runs.
    #[serde(skip)]
    pub spent: Option<Spent>,
    /// What it was allowed since its start, for a view that draws it over time.
    #[serde(skip)]
    pub allowed: Vec<Allowed>,
    pub running_ms: u64,
    pub pid: u32,
    /// False once the process that took the lease has exited and only its children hold it.
    pub holder_alive: bool,
    /// Whether admission charges its grant to the machine. A run inside a live parent's grant is
    /// not charged again, so a total of held threads leaves it out. It is not in the queue's JSON.
    #[serde(skip)]
    pub machine_charge: bool,
    /// The launch receipt says the payload has not passed the resource check yet.
    #[serde(skip)]
    pub waiting_to_start: bool,
    /// Only the external services of this run are left.
    #[serde(skip)]
    pub cleanup_pending: bool,
    /// The project of the live run whose grant holds it, exactly when it is not charged. Its use
    /// is measured inside that run's slice. It is not in the queue's JSON.
    #[serde(skip)]
    pub parent_project: Option<String>,
    /// A claim, such as on a run's outputs: no threads, memory or slice of its own, because the
    /// run it is part of counts its use. It is not in the queue's JSON.
    #[serde(skip)]
    pub claim: bool,
    /// What each of its targets does now, when the run says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targets: Option<Vec<Target>>,
    /// The steps that those targets need. They are not in the queue's JSON.
    #[serde(skip)]
    pub steps: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_uncertainty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_uncertainty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_start_block: Option<String>,
}

impl Running {
    /// `ended`: only its services are left.
    fn from_live(
        live: &Live,
        (told, ended): (Told<'_>, bool),
        look: &Look<'_>,
        holder_alive: bool,
    ) -> Self {
        let ticket = &live.lease.ticket;
        Self {
            run: ticket.run.clone(),
            project: ticket.who.project.clone(),
            worktree: ticket.who.worktree.clone(),
            target: ticket.who.target.clone(),
            class: ticket.who.class,
            priority: ticket.who.priority,
            started_by: ticket.who.started_by.clone(),
            fastgate: ticket.who.fastgate.clone(),
            threads: live.charged_threads(),
            threads_max: ticket.ask.threads_max,
            start: live.lease.grant.start,
            start_reason: live
                .lease
                .grant
                .start
                .map(fastgate_schedule::reason::start_text),
            memory: live.lease.grant.memory,
            memory_now: live.memory_now,
            cpu_threads: live.cpu_threads,
            thread_sharing: Default::default(),
            thread_use: look.threads(live, told, ended),
            memory_use: look.memory(live),
            spent: told.spent(live),
            allowed: told.allowed(look.now_ms),
            running_ms: look.now_ms.saturating_sub(live.lease.grant.at_ms),
            pid: ticket.who.pid,
            holder_alive,
            machine_charge: true,
            waiting_to_start: false,
            cleanup_pending: ended,
            parent_project: None,
            claim: false,
            targets: None,
            steps: Vec::new(),
            disk_start_block: None,
            group_uncertainty: None,
            launch_uncertainty: None,
        }
    }
}

fn zero(n: &u64) -> bool {
    *n == 0
}

/// A run that waits.
#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_detail: Option<fastgate_schedule::schedule::MemoryWait>,
    /// The starter whose CPU mask the queue can show while it waits.
    #[serde(skip)]
    pub pid: u32,
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    /// Who started the command it belongs to.
    pub started_by: Starter,
    /// The version of fastgate it runs with. A run of an older fastgate does not say it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fastgate: Option<String>,
    pub threads_min: u32,
    pub threads_max: u32,
    pub memory: u64,
    #[serde(skip_serializing_if = "zero")]
    pub service_bytes: u64,
    pub waited_ms: u64,
    /// From 1 in the runnable plan. Zero means there is no place in that plan.
    pub place: usize,
    /// Why it waits; `None` when the plan would start it at its next check.
    pub reason: Option<Reason>,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    /// Earlier waiting or offered runs in the plan.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ahead: Vec<RunId>,
    /// Live grants relevant to the resource being reported.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holding: Vec<RunId>,
    /// How long until it may start, from the recent wall times of what runs; `None` when unknown.
    pub estimate_ms: Option<u64>,
}

fn measured_busy(machine: &Machine, uses_counters: bool) -> Option<f64> {
    (!uses_counters || machine.cpu_window_ms.is_some()).then_some(machine.busy_threads)
}

impl Snapshot {
    /// Why a run holding a lease cannot start new work under the current memory reading.
    pub fn memory_start_block(&self) -> Option<String> {
        let look = crate::launch::Reading::of(&self.machine);
        crate::launch::start_block(&look, self.budget.floor)
            .or_else(|| self.missing_pressure.clone())
    }

    /// The machine with no queue in it yet, for a reader that creates nothing.
    pub fn idle(limits: &fastgate_schedule::Limits) -> fastgate_diag::Result<Self> {
        let probe = crate::Probe::configured();
        let mut machine = probe.read()?;
        if matches!(probe, crate::Probe::Live) {
            machine.busy_threads =
                crate::machine::busy_threads(std::time::Duration::from_millis(250))?;
        }
        let budget = limits.budget(&machine)?;
        let (thread_use, memory_use) = of_all(&budget, &[]);
        Ok(Self {
            measured_busy: Some(machine.busy_threads),
            containment: Containment::selected(true),
            budget,
            thread_use,
            memory_use,
            machine,
            running: Vec::new(),
            waiting: Vec::new(),
            damaged: Vec::new(),
            missing_pressure: None,
        })
    }
}

impl Queue {
    /// The queue as it stands. Nothing is written but the CPU sampler's readings.
    pub fn snapshot(&self) -> fastgate_diag::Result<Snapshot> {
        self.read_snapshot(false)
    }

    /// Read the launch receipts only when asked why a run waits.
    pub fn explain(&self) -> fastgate_diag::Result<Snapshot> {
        self.read_snapshot(true)
    }

    fn read_snapshot(&self, explain: bool) -> fastgate_diag::Result<Snapshot> {
        let admission = self.store.admission()?;
        let mut scan = self.store.scan()?;
        let machine = self.looked(&admission, &mut scan)?;
        let tickets = self.tickets(&mut scan);
        drop(admission);
        let machine = self.shown_busy(machine)?;
        let disk = crate::disk::ProbeReader::default();
        self.view(scan, tickets, machine, &disk, explain)
    }

    /// The queue as it stands, read without the admission lock and without writing anything, for
    /// a view that refreshes often: a run never waits on it. Entries are locked before they are
    /// renamed into place, so the scan sees each entry whole.
    /// The CPU is measured against `window`, this reader's own last reading, and the disks are
    /// probed through `disk`, the reader's own pool, kept between looks.
    pub fn glimpse(
        &self,
        window: &mut CpuWindow,
        disk: &crate::DiskProbes,
    ) -> fastgate_diag::Result<Snapshot> {
        let mut scan = self.store.scan()?;
        let mut machine = self.machine_beside(&mut scan)?;
        let tickets = self.tickets(&mut scan);
        if matches!(self.probe, crate::Probe::Live) && crate::machine::CPU_COUNTERS {
            (machine.busy_threads, machine.cpu_window_ms) = window.sample(&mut scan.leases)?;
        }
        let machine = self.shown_busy(machine)?;
        self.view(scan, tickets, machine, disk.reader(), false)
    }

    /// Where the host keeps no CPU counters, admission measures no load, so a view shows the whole
    /// machine's busy threads over a short window instead, read with no lock held.
    fn shown_busy(&self, mut machine: Machine) -> fastgate_diag::Result<Machine> {
        if matches!(self.probe, crate::Probe::Live) && !crate::machine::CPU_COUNTERS {
            machine.busy_threads =
                crate::machine::busy_threads(std::time::Duration::from_millis(250))?;
        }
        Ok(machine)
    }

    /// The waiting tickets, with the ones handed back to a parent, and their rooms sampled.
    fn tickets(&self, scan: &mut crate::store::Scan) -> Vec<fastgate_schedule::model::Ticket> {
        let mut tickets = scan.tickets.clone();
        tickets.extend(scan.returned_tickets());
        self.store.sample_child_rooms(scan, &tickets);
        tickets
    }

    fn view(
        &self,
        scan: crate::store::Scan,
        tickets: Vec<fastgate_schedule::model::Ticket>,
        machine: Machine,
        disk: &crate::disk::ProbeReader,
        explain: bool,
    ) -> fastgate_diag::Result<Snapshot> {
        let budget = crate::admit::budget(&self.limits, &machine, &scan.leases)?;
        let disk = disk.observe(
            scan.tickets
                .iter()
                .chain(scan.leases.iter().map(|live| &live.lease.ticket))
                .filter_map(|ticket| ticket.disk.as_ref()),
        );
        let mut plan = plan_observed(&self.limits, &machine, &scan, tickets.clone(), &disk)?;
        if let Some(d) = scan.damaged.iter().find(|d| d.blocks_plan()) {
            plan.wait_all(&Reason::Damaged { run: d.run.clone() });
        }
        let now = now_ms();
        let look = Look {
            now_ms: now,
            machine: &machine,
            budget: &budget,
            leases: &scan.leases,
        };
        let mut running: Vec<Running> = scan
            .charged_leases()
            .filter(|l| !l.lease.kept_service())
            .map(|l| running(&self.store, l, &look, &disk, explain))
            .collect();
        let (thread_use, memory_use) = of_all(&budget, &running);
        let boards = self.store.boards(running.iter().map(|r| &r.run));
        for (run, doing) in running.iter_mut().zip(boards) {
            let Some(doing) = doing else { continue };
            (run.targets, run.steps) = (Some(doing.targets), doing.steps);
        }
        let ends = self.ends(&scan.leases);
        let mut waiting = planned_waiting(
            &plan,
            |run| tickets.iter().find(|ticket| &ticket.run == run),
            &scan,
            &machine,
            &ends,
            now,
        );
        let stalled = Verdict::Waits {
            reason: Reason::Stalled,
            place: 0,
        };
        waiting.extend(scan.stalled.iter().map(|t| waiting_row(t, &stalled, now)));
        add_ahead(&mut waiting);
        estimate_waits(&mut waiting, &ends);
        // A missing reading can never publish a pressure marker. Use the same boot
        // check as a launcher without changing anything from this read-only view.
        let missing_pressure = if explain
            && matches!(self.probe, crate::Probe::Live)
            && machine.memory_full10.is_none()
        {
            self.store.observe_pressure(None).err().map(|d| d.cause)
        } else {
            None
        };
        Ok(Snapshot {
            missing_pressure,
            measured_busy: measured_busy(&machine, self.counts_cpu()),
            containment: Containment::selected(self.scopes),
            machine,
            budget,
            thread_use,
            memory_use,
            running,
            waiting,
            damaged: scan.damaged,
        })
    }

    /// Each running lease's expected time left, from its target's recent wall times.
    fn ends(&self, leases: &[Live]) -> Vec<(Option<u64>, u32, u64)> {
        leases
            .iter()
            .filter(|live| fastgate_schedule::schedule::machine_charge(&live.lease.ticket, leases))
            .map(|l| {
                let who = &l.lease.ticket.who;
                let expected = l.lease.ticket.expected_ms.or_else(|| {
                    self.store
                        .workload_history(&who.project, &who.target, who.class)
                        .ok()?
                        .usual_ms()
                });
                let left = expected.map(|wall_ms| wall_ms.saturating_sub(l.age_ms));
                (left, l.charged_threads(), l.charged())
            })
            .collect()
    }
}

fn running(
    store: &crate::Store,
    l: &Live,
    look: &Look<'_>,
    disk: &crate::disk::ProbeSet,
    explain: bool,
) -> Running {
    let (t, leases) = (&l.lease.ticket, look.leases);
    let parent = fastgate_schedule::schedule::holding_parent(t, leases);
    let holder_alive = procs::starter_runs(&t.who);
    let launch = store.launch_record(&t.run);
    let record = launch.as_ref().ok().and_then(Option::as_ref);
    let waiting = if explain
        && holder_alive
        && let Some(r) = record
        && r.registered == Some(t.seq)
        && let Some(name) = &r.ack
    {
        crate::launch::waiting_to_start(store, &t.registration(), name)
    } else {
        Ok(false)
    };
    let services_left = record.is_some_and(|r| {
        matches!(
            r.stage,
            crate::store::Stage::Ended | crate::store::Stage::Running
        ) && r.registered == Some(t.seq)
            && !r.external_services.is_empty()
            && r.external_memory
                .is_some_and(|b| b.get() == l.lease.grant.memory)
    });
    let told = (Told::of(record, t.seq), services_left);
    Running {
        thread_sharing: record
            .filter(|r| r.registered == Some(t.seq))
            .map(|r| r.sharing.clone())
            .unwrap_or_default(),
        waiting_to_start: waiting.as_ref().is_ok_and(|waiting| *waiting),
        machine_charge: parent.is_none(),
        parent_project: parent.map(|p| p.lease.ticket.who.project.clone()),
        claim: t.ask.claims_only(),
        disk_start_block: disk
            .blockages(crate::disk::policies_for(leases, &t.registration(), true))
            .as_ref()
            .map(reason_text),
        group_uncertainty: launch
            .as_ref()
            .map_err(|d| d.cause.clone())
            .and_then(|r| group_uncertainty(store, t, r.as_ref()))
            .unwrap_or_else(|why| Some(format!("its process group cannot be verified: {why}"))),
        launch_uncertainty: match waiting {
            Err(why) => Some(format!("its start receipt cannot be verified: {why}")),
            _ => launch_uncertainty(store, t, holder_alive, record),
        },
        ..Running::from_live(l, told, look, holder_alive)
    }
}

fn launch_uncertainty(
    store: &crate::Store,
    ticket: &fastgate_schedule::model::Ticket,
    holder_alive: bool,
    record: Option<&crate::store::LaunchRecord>,
) -> Option<String> {
    if holder_alive {
        return None;
    }
    let record = record?;
    if !record.awaiting_attachment() {
        return None;
    }
    let detail = match store.pending_monitor(&ticket.run, record).ok()?? {
        // Whoever still holds the lease's lock can send the request, so no cancel settles it yet.
        _ if liveness(&store.lease_path(&ticket.run)) == Liveness::Alive => {
            return Some(
                "its request to systemd has not ended, so its threads stay held until it does"
                    .into(),
            );
        }
        crate::scope::SliceOwnership::Submitting { .. } => "its launch was not confirmed",
        _ => "its unstarted slice is still retiring",
    };
    Some(format!(
        "{detail}; run `fastgate queue cancel {}` to settle it",
        ticket.run
    ))
}

fn group_uncertainty(
    store: &crate::Store,
    ticket: &fastgate_schedule::model::Ticket,
    record: Option<&crate::store::LaunchRecord>,
) -> Result<Option<String>, String> {
    use crate::machine::units::group::members as group;
    use crate::machine::witness;
    let Some(record) = record else {
        return Ok(None);
    };
    let Some((leader, start)) = record.group else {
        return Ok(None);
    };
    if procs::running(leader, start)?
        || store.launch_presence(record) != crate::store::Presence::Present
    {
        return Ok(None);
    }
    if let Some(name) = &record.ack {
        let command = crate::launch::acknowledged_process(store, &ticket.registration(), name)?;
        let members = witness::anchors(&store.dir("launch").join(name))?;
        for anchor in command.into_iter().chain(members) {
            if group::anchor_alive(leader, anchor)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(
        "its process group is populated but no recorded member still identifies it".into(),
    ))
}

fn planned_waiting<'a>(
    plan: &Plan,
    ticket_for: impl Fn(&RunId) -> Option<&'a Ticket>,
    scan: &crate::store::Scan,
    machine: &Machine,
    ends: &[(Option<u64>, u32, u64)],
    now: u64,
) -> Vec<Waiting> {
    let live = &scan.leases;
    let mut offers = Vec::new();
    let mut rows = Vec::new();

    for (run, verdict) in &plan.entries {
        let Some(ticket) = ticket_for(run) else {
            continue;
        };
        let mut row = waiting_row(ticket, verdict, now);
        if let Some(reason) = &row.reason {
            row.holding = holds::holding(ticket, reason, live);
        }
        if ticket.parent.is_none() {
            let offered = match verdict {
                Verdict::Granted { memory, .. } => Some(*memory),
                Verdict::Waits { .. } => plan.early.get(run).copied(),
            };
            if let Some((budget, floor)) = memory_basis(verdict) {
                let holders = live
                    .iter()
                    .filter(|l| fastgate_schedule::schedule::machine_charge(&l.lease.ticket, live))
                    .zip(ends)
                    .filter(|(l, _)| !scan.is_returned(l))
                    .map(|(l, end)| (l, end.0));
                let mut ask = ticket.clone();
                ask.lapse(plan.boot_ms);
                if let Some(floor) = floor {
                    ask.policy.kept.floor = floor;
                }
                row.memory_detail = Some(fastgate_schedule::schedule::MemoryWait::new(
                    machine,
                    &ask,
                    budget,
                    holders,
                    offers.iter().copied(),
                ));
            }
            if let Some(memory) = offered {
                offers.push((ticket, memory));
            }
        }
        rows.push(row);
    }
    rows
}

fn memory_basis(verdict: &Verdict) -> Option<(bool, Option<u64>)> {
    match verdict {
        Verdict::Granted { reserve, .. } => Some((false, Some(reserve.floor))),
        Verdict::Waits {
            reason: Reason::Floor { floor, .. },
            ..
        } => Some((false, Some(*floor))),
        Verdict::Waits {
            reason: Reason::Memory { .. },
            ..
        } => Some((true, None)),
        _ => None,
    }
}

fn waiting_row(t: &Ticket, verdict: &Verdict, now: u64) -> Waiting {
    let (place, reason) = match verdict {
        Verdict::Waits { reason, place } => (*place, Some(reason.clone())),
        Verdict::Granted { .. } => (0, None),
    };
    Waiting {
        memory_detail: None,
        pid: t.who.pid,
        run: t.run.clone(),
        project: t.who.project.clone(),
        worktree: t.who.worktree.clone(),
        target: t.who.target.clone(),
        class: t.who.class,
        priority: t.who.priority,
        started_by: t.who.started_by.clone(),
        fastgate: t.who.fastgate.clone(),
        threads_min: t.ask.threads_min,
        threads_max: t.ask.threads_max,
        memory: t.ask.memory,
        service_bytes: t.ask.service_bytes,
        waited_ms: now.saturating_sub(t.asked_at_ms),
        place,
        why: reason.as_ref().map_or_else(
            || "it starts at its next check".to_owned(),
            |reason| fastgate_schedule::reason::waiting_text(reason, t.ask.service_bytes),
        ),
        reason,
        expected_ms: t.expected_ms,
        ahead: Vec::new(),
        holding: Vec::new(),
        estimate_ms: None,
    }
}

fn add_ahead(waiting: &mut [Waiting]) {
    let mut earlier = Vec::new();
    for row in waiting {
        if row.place > 0 {
            row.ahead.clone_from(&earlier);
        }
        if row.place > 0 || row.reason.is_none() {
            earlier.push(row.run.clone());
        }
    }
}

/// For each run that waits for threads or memory, the time until enough running leases end to
/// make room for it and every run ahead of it. Unknown when a lease it needs has no history.
fn estimate_waits(waiting: &mut [Waiting], ends: &[(Option<u64>, u32, u64)]) {
    let mut ends: Vec<_> = ends.to_vec();
    ends.sort_by_key(|(left, ..)| left.unwrap_or(u64::MAX));
    let (mut ahead_t, mut ahead_m) = (0u64, 0u64);
    for w in waiting.iter_mut().filter(|w| w.place > 0) {
        let deficit = match &w.reason {
            // The end of a run frees nothing that other programs take.
            Some(Reason::Threads {
                need,
                free,
                outside: None,
            }) => Some((u64::from(need - free.min(need)), 0)),
            Some(Reason::Memory { need, free }) => Some((0, need.saturating_sub(*free))),
            Some(Reason::Floor {
                available,
                floor,
                need,
                ..
            }) => Some((0, (need + floor).saturating_sub(*available))),
            _ => None,
        };
        if let Some(Reason::Narrow { within_ms, .. }) = &w.reason {
            w.estimate_ms = Some(*within_ms);
        }
        if let Some((t, m)) = deficit {
            w.estimate_ms = time_to_free(&ends, t + ahead_t, m + ahead_m);
        }
        ahead_t += u64::from(w.threads_min);
        ahead_m += w.memory;
    }
}

/// When leases ending in order free `threads` and `memory`.
fn time_to_free(ends: &[(Option<u64>, u32, u64)], threads: u64, memory: u64) -> Option<u64> {
    let (mut t, mut m) = (0u64, 0u64);
    if threads == 0 && memory == 0 {
        return Some(0);
    }
    for (left, lt, lm) in ends {
        t += u64::from(*lt);
        m += lm;
        if t >= threads && m >= memory {
            return *left;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_schedule::schedule::Outside;

    #[test]
    fn a_missing_cpu_interval_is_not_an_idle_machine() {
        let mut m = fastgate_schedule::model::Machine::fixed(32, 1 << 30, 1 << 30);
        assert_eq!(super::measured_busy(&m, true), None);
        assert_eq!(super::measured_busy(&m, false), Some(0.0));
        m.busy_threads = 4.0;
        assert_eq!(
            super::measured_busy(&m, true),
            None,
            "even a nonzero estimate is not a sample"
        );
        m.cpu_window_ms = Some(3000);
        m.busy_threads = 27.0;
        assert_eq!(super::measured_busy(&m, true), Some(27.0));
        m.busy_threads = 0.0;
        assert_eq!(super::measured_busy(&m, true), Some(0.0));
    }

    fn row(run: &str, reason: Reason) -> Waiting {
        Waiting {
            memory_detail: None,
            pid: 0,
            run: RunId::new(run).expect("id"),
            project: "p".into(),
            worktree: PathBuf::from("/w"),
            target: "t".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            started_by: Starter::Person,
            fastgate: None,
            threads_min: 1,
            threads_max: 1,
            memory: 1,
            service_bytes: 0,
            waited_ms: 0,
            place: 1,
            why: String::new(),
            reason: Some(reason),
            expected_ms: None,
            ahead: Vec::new(),
            holding: Vec::new(),
            estimate_ms: None,
        }
    }

    #[test]
    fn only_a_wait_for_room_every_run_shares_gets_an_estimate() {
        let ends = [(Some(5_000), 4, 0)];
        let outside = Some(Outside {
            cores: 8,
            others: 8,
            runs: 0,
        });
        let mut rows = [
            row(
                "shared",
                Reason::Threads {
                    need: 1,
                    free: 0,
                    outside: None,
                },
            ),
            row("own", Reason::ShareThreads { need: 1, free: 0 }),
            row(
                "full",
                Reason::Threads {
                    need: 1,
                    free: 0,
                    outside,
                },
            ),
        ];
        estimate_waits(&mut rows, &ends);
        assert_eq!(rows[0].estimate_ms, Some(5_000));
        assert_eq!(
            rows[1].estimate_ms, None,
            "another project's end frees no share of this one"
        );
        assert_eq!(rows[2].estimate_ms, None, "nor what other programs take");
    }

    #[test]
    fn an_offered_grant_is_still_ahead_until_its_lease_is_live() {
        let mut offered = row(
            "offered",
            Reason::Threads {
                need: 1,
                free: 0,
                outside: None,
            },
        );
        offered.place = 0;
        offered.reason = None;
        let mut rows = [
            offered,
            row(
                "next",
                Reason::Threads {
                    need: 1,
                    free: 0,
                    outside: None,
                },
            ),
        ];
        add_ahead(&mut rows);
        assert_eq!(rows[1].ahead, vec![RunId::new("offered").unwrap()]);
    }
}
